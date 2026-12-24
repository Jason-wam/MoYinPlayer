//! 苹果 CMS 插件模型：多个 API 配置、影片/分集转换、剧集合集缓存与封面磁盘缓存。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use super::collection::CollectionView;
use super::film::{Chapter, Film};
use super::plugin::SourceId;
use crate::media::maccms::{
    self, DownloadedMacCmsCover, MacCmsClient, MacCmsError, MacCmsPage, MacCmsVideo,
};

pub const MAX_APIS: usize = 16;
const PLACEHOLDER_IMAGE: &str = "placeholder.jpg";
const POSTER_DIR: &str = "maccms-posters";

/// 苹果 CMS 封面地址缓存（规范化的系列 film id → (封面 URL, 接口 Referer)），供队列按需补图。
fn cover_source_cache() -> &'static RwLock<HashMap<String, (String, String)>> {
    static CACHE: OnceLock<RwLock<HashMap<String, (String, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// 记录一页全部影片的封面地址（即使本页只预下载了前几张，后续滚动也能懒加载）。
pub fn register_cover_urls(page: &MacCmsPage, apis: &[MacCmsApi]) {
    let mut guard = cover_source_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner());
    for video in &page.videos {
        let pic = video.pic.trim();
        if pic.is_empty() {
            continue;
        }
        let referer = apis
            .iter()
            .find(|api| api.id == video.api_id)
            .map(|api| maccms::referer_of(&api.url))
            .unwrap_or_default();
        guard.insert(
            maccms::series_film_id(&video.api_id, &video.id),
            (pic.to_owned(), referer),
        );
    }
}

pub fn cover_source_for_film_id(film_id: &str) -> Option<(String, String)> {
    let key = canonical_film_id(film_id);
    cover_source_cache()
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(&key)
        .cloned()
}

const MAIN_CHAPTER: &[Chapter] = &[Chapter {
    name: "正片",
    at: 0,
}];

/// 一个苹果 CMS 开放接口配置（无需登录凭据）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacCmsApi {
    pub id: String,
    pub name: String,
    pub url: String,
}

impl MacCmsApi {
    fn host_of(url: &str) -> String {
        let raw = url.trim();
        let without_scheme = raw
            .strip_prefix("https://")
            .or_else(|| raw.strip_prefix("http://"))
            .unwrap_or(raw);
        let host = without_scheme
            .split(['/', '?'])
            .next()
            .unwrap_or(without_scheme);
        host.trim().to_owned()
    }

    /// 展示名称：用户未命名时使用接口域名。
    pub fn display_name(&self) -> String {
        let name = self.name.trim();
        if !name.is_empty() {
            return name.to_owned();
        }
        let host = Self::host_of(&self.url);
        if host.is_empty() {
            "苹果 CMS 接口".to_owned()
        } else {
            host
        }
    }

    /// 校验并规整字段：自动补全 `https://`，拒绝空地址或带空格的非法地址。
    pub fn validated(&self) -> Result<Self, String> {
        let id = self.id.trim();
        if id.is_empty() {
            return Err("接口缺少内部标识，请重新添加".to_owned());
        }
        let raw = self.url.trim();
        if raw.is_empty() {
            return Err("请填写苹果 CMS 接口地址".to_owned());
        }
        if raw.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
            return Err("接口地址不能包含空格或控制字符".to_owned());
        }
        let url = if raw.starts_with("http://") || raw.starts_with("https://") {
            raw.to_owned()
        } else if raw.contains("://") {
            return Err("接口地址仅支持 http:// 或 https://".to_owned());
        } else {
            format!("https://{raw}")
        };
        let host = Self::host_of(&url);
        let is_localhost = host == "localhost" || host.starts_with("localhost:");
        if host.is_empty() || (!host.contains('.') && !is_localhost) {
            return Err("接口地址缺少有效主机名".to_owned());
        }
        let name = self.name.trim();
        let name = if name.is_empty() {
            host
        } else {
            name.to_owned()
        };
        Ok(Self {
            id: id.to_owned(),
            name,
            url,
        })
    }

    pub fn endpoint(&self) -> String {
        self.url.trim().to_owned()
    }
}

/// `state.json` 中的苹果 CMS 配置（支持多个 API）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacCmsPrefs {
    pub apis: Vec<MacCmsApi>,
}

impl MacCmsPrefs {
    pub fn normalized(mut self) -> Self {
        let mut seen = std::collections::BTreeSet::new();
        self.apis = self
            .apis
            .into_iter()
            .filter_map(|api| api.validated().ok())
            .filter(|api| seen.insert(api.id.clone()))
            .take(MAX_APIS)
            .collect();
        self
    }

    pub fn is_empty(&self) -> bool {
        self.apis.is_empty()
    }

    pub fn api(&self, id: &str) -> Option<&MacCmsApi> {
        self.apis.iter().find(|api| api.id == id)
    }
}

fn prefs_lock() -> &'static RwLock<MacCmsPrefs> {
    static PREFS: OnceLock<RwLock<MacCmsPrefs>> = OnceLock::new();
    PREFS.get_or_init(|| RwLock::new(MacCmsPrefs::default()))
}

pub fn prefs() -> MacCmsPrefs {
    prefs_lock()
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .clone()
}

pub fn set_prefs(next: MacCmsPrefs) {
    if let Ok(mut guard) = prefs_lock().write() {
        *guard = next.normalized();
    }
}

pub fn reset_prefs() {
    set_prefs(MacCmsPrefs::default());
}

pub fn next_api_id(prefs: &MacCmsPrefs) -> String {
    let mut index = 1usize;
    loop {
        let candidate = format!("mac-{index}");
        if !prefs.apis.iter().any(|api| api.id == candidate) {
            return candidate;
        }
        index += 1;
    }
}

/// 按请求里的目标接口顺序取得可用的配置快照。
pub fn apis_for_targets(targets: &[String]) -> Vec<MacCmsApi> {
    let prefs = prefs();
    targets
        .iter()
        .filter_map(|id| prefs.api(id).cloned())
        .collect()
}

/// 一次苹果 CMS 片库请求：选定接口（或根搜索时的全部接口）、页码与关键词。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacCmsFeedRequest {
    pub targets: Vec<String>,
    pub page: u32,
    pub keyword: String,
}

/// 向一个或多个目标接口拉取页面；多接口聚合用于根目录下的跨接口搜索。
pub fn fetch_feed(
    client: &MacCmsClient,
    request: &MacCmsFeedRequest,
    apis: &[MacCmsApi],
) -> Result<MacCmsPage, MacCmsError> {
    let single = request.targets.len() == 1;
    let mut aggregated = MacCmsPage {
        videos: Vec::new(),
        page: request.page.max(1),
        page_count: 1,
        total: 0,
        posters: Vec::new(),
        poster_failures: 0,
    };
    let mut errors = Vec::new();
    let mut succeeded = 0usize;
    for api in apis {
        if !request.targets.iter().any(|id| id == &api.id) {
            continue;
        }
        match client.fetch_page(
            &api.id,
            &api.display_name(),
            &api.url,
            request.page,
            &request.keyword,
        ) {
            Ok(mut page) => {
                succeeded += 1;
                if single {
                    aggregated.page = page.page;
                    aggregated.page_count = page.page_count.max(1);
                }
                aggregated.total = aggregated.total.saturating_add(page.total);
                aggregated.poster_failures += page.poster_failures;
                aggregated.videos.append(&mut page.videos);
                aggregated.posters.append(&mut page.posters);
            }
            Err(err) => errors.push(format!("{}：{}", api.display_name(), err.message())),
        }
    }
    if succeeded == 0 {
        if errors.is_empty() {
            return Err(MacCmsError::Api("未找到可用的苹果 CMS 接口".to_owned()));
        }
        return Err(MacCmsError::Api(errors.join("；")));
    }
    if !single {
        aggregated.page = 1;
        aggregated.page_count = 1;
    }
    Ok(aggregated)
}

pub fn poster_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(POSTER_DIR)
}

/// 分集复用所属影片的海报缓存文件，避免每集重复缓存同一张封面。
fn canonical_film_id(film_id: &str) -> String {
    maccms::parse_episode_film_id(film_id)
        .map(|(series, _)| series)
        .unwrap_or_else(|| film_id.to_owned())
}

/// 以 film id 生成稳定的 ASCII 文件名，供 `Assets` 按 `maccms-` 前缀查找。
pub fn poster_file_name(film_id: &str) -> String {
    let canonical = canonical_film_id(film_id);
    let mut prefix: String = canonical
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .take(40)
        .collect();
    if prefix.is_empty() {
        prefix.push_str("maccms");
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

pub fn write_poster_bytes(config_dir: &Path, cover: &DownloadedMacCmsCover) -> Result<(), String> {
    let dir = poster_dir(config_dir);
    fs::create_dir_all(&dir).map_err(|err| format!("创建苹果 CMS 封面缓存目录失败：{err}"))?;
    let file = dir.join(poster_file_name(&cover.film_id));
    fs::write(&file, &cover.bytes).map_err(|err| format!("写入苹果 CMS 封面缓存失败：{err}"))
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn parse_year(text: &str) -> u16 {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    if digits.len() >= 4 {
        if let Ok(year) = digits[..4].parse::<u16>() {
            if (1900..=2100).contains(&year) {
                return year;
            }
        }
    }
    0
}

fn collection_cache() -> &'static RwLock<HashMap<String, CollectionView>> {
    static CACHE: OnceLock<RwLock<HashMap<String, CollectionView>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn store_collection(series_id: &str, title: &str, films: &[Film]) {
    let view = CollectionView {
        source: SourceId::AppleCms,
        title: title.to_owned(),
        films: films.to_vec(),
    };
    collection_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .insert(series_id.to_owned(), view);
}

pub fn collection_for_film_id(film_id: &str) -> Option<CollectionView> {
    let key = canonical_film_id(film_id);
    collection_cache()
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(&key)
        .cloned()
}

pub fn clear_collections() {
    collection_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
    cover_source_cache()
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
}

pub fn reset_runtime() {
    clear_collections();
    reset_prefs();
}

fn series_film(video: &MacCmsVideo, path: String, episode_count: usize) -> Film {
    let year = parse_year(&video.year);
    let res = if !video.remarks.is_empty() {
        video.remarks.clone()
    } else if year > 0 {
        year.to_string()
    } else {
        "在线".to_owned()
    };
    let title = video.name.clone();
    let kind = if video.kind.is_empty() {
        "影视".to_owned()
    } else {
        video.kind.clone()
    };
    Film {
        id: leak(maccms::series_film_id(&video.api_id, &video.id)),
        cn: leak(video.name.clone()),
        en: "",
        img: PLACEHOLDER_IMAGE,
        alt: leak(format!("《{title}》苹果 CMS 封面")),
        year,
        director: leak(if video.director.is_empty() {
            video.api_name.clone()
        } else {
            video.director.clone()
        }),
        genre: leak(kind),
        duration: (episode_count.max(1) as u32).saturating_mul(2400),
        progress: 0,
        res: leak(res),
        spec: leak("苹果 CMS · 在线播放".to_owned()),
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: leak(format!("{}.maccms", video.id)),
        path: leak(path),
        sub: leak(format!(
            "{}{}",
            video.api_name,
            if video.actor.is_empty() {
                String::new()
            } else {
                format!(" · {}", video.actor)
            }
        )),
        want: false,
        chapters: MAIN_CHAPTER,
    }
}

fn episode_film(video: &MacCmsVideo, number: u32, title: &str, url: &str, year: u16) -> Film {
    let kind = if video.kind.is_empty() {
        "影视".to_owned()
    } else {
        video.kind.clone()
    };
    Film {
        id: leak(maccms::episode_film_id(&video.api_id, &video.id, number)),
        cn: leak(title.to_owned()),
        en: "",
        img: PLACEHOLDER_IMAGE,
        alt: leak(format!("《{}》{title} 苹果 CMS 封面", video.name)),
        year,
        director: leak(video.name.clone()),
        genre: leak(kind),
        duration: 2400,
        progress: 0,
        res: "在线",
        spec: "苹果 CMS · 在线播放",
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: leak(format!("{}-ep{number}.m3u8", video.id)),
        path: leak(url.to_owned()),
        sub: leak(format!("{} · {} · {title}", video.api_name, video.name)),
        want: false,
        chapters: MAIN_CHAPTER,
    }
}

/// 把接口里的一部影片转换为片库条目；多集影片建立剧集合集并返回第 1 集条目，
/// 单片影片直接返回带播放地址的影片条目。
pub fn video_to_film(video: &MacCmsVideo) -> &'static Film {
    let year = parse_year(&video.year);
    let episodes = video
        .best_source()
        .map(|source| source.episodes.as_slice())
        .unwrap_or(&[]);
    if episodes.len() <= 1 {
        let path = episodes
            .first()
            .map(|episode| episode.url.clone())
            .unwrap_or_default();
        let count = episodes.len().max(1);
        return Box::leak(Box::new(series_film(video, path, count)));
    }
    let episode_films: Vec<Film> = episodes
        .iter()
        .enumerate()
        .map(|(index, episode)| {
            episode_film(video, index as u32 + 1, &episode.title, &episode.url, year)
        })
        .collect();
    let first = episode_films[0];
    let series_id = maccms::series_film_id(&video.api_id, &video.id);
    store_collection(&series_id, &video.name, &episode_films);
    Box::leak(Box::new(first))
}

/// 把一页接口结果转换为片库条目（保留顺序并去重 id）。
pub fn ingest_page(page: &MacCmsPage) -> Vec<&'static Film> {
    let mut films = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for video in &page.videos {
        // 先登记多集剧集的合集缓存，再列出系列条目供点击进入。
        let _ = video_to_film(video);
        let listing = Box::leak(Box::new(series_film_for(video)));
        if seen.insert(listing.id) {
            films.push(&*listing);
        }
    }
    films
}

/// 列表展示用的系列条目：点击多集影片时用它的系列 id 查找剧集合集。
pub fn series_film_for(video: &MacCmsVideo) -> Film {
    let episodes = video
        .best_source()
        .map(|source| source.episodes.len())
        .unwrap_or(0);
    let path = if episodes == 1 {
        video.best_source().unwrap().episodes[0].url.clone()
    } else {
        String::new()
    };
    series_film(video, path, episodes.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::maccms::{MacCmsEpisode, MacCmsPlaySource};

    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn sample_video(episodes: usize) -> MacCmsVideo {
        MacCmsVideo {
            api_id: "mac-1".to_owned(),
            api_name: "测试源".to_owned(),
            id: "100".to_owned(),
            name: "测试剧".to_owned(),
            pic: "https://img.example/a.jpg".to_owned(),
            year: "2024".to_owned(),
            kind: "国产剧".to_owned(),
            remarks: "全2集".to_owned(),
            content: String::new(),
            actor: String::new(),
            director: String::new(),
            area: String::new(),
            lang: String::new(),
            updated: String::new(),
            play_sources: vec![MacCmsPlaySource {
                flag: "m3u8".to_owned(),
                episodes: (1..=episodes)
                    .map(|n| MacCmsEpisode {
                        title: format!("第{n}集"),
                        url: format!("https://cdn.example/{n}.m3u8"),
                    })
                    .collect(),
            }],
        }
    }

    #[test]
    fn api_validation_normalizes_scheme_and_name() {
        let api = MacCmsApi {
            id: "mac-1".to_owned(),
            name: String::new(),
            url: "demo.example/api.php/provide/vod/".to_owned(),
        }
        .validated()
        .expect("valid");
        assert_eq!(api.url, "https://demo.example/api.php/provide/vod/");
        assert_eq!(api.display_name(), "demo.example");
        assert!(MacCmsApi {
            id: "mac-1".to_owned(),
            name: String::new(),
            url: "not a url".to_owned(),
        }
        .validated()
        .is_err());
    }

    #[test]
    fn multi_episode_video_builds_collection_and_episode_films() {
        let _ = &LOCK.lock();
        clear_collections();
        let video = sample_video(2);
        let series = series_film_for(&video);
        let first = video_to_film(&video);
        assert_eq!(first.id, maccms::episode_film_id("mac-1", "100", 1));
        assert_eq!(first.cn, "第1集");
        assert_eq!(first.path, "https://cdn.example/1.m3u8");
        let collection = collection_for_film_id(series.id).expect("collection");
        assert_eq!(collection.source, SourceId::AppleCms);
        assert_eq!(collection.title, "测试剧");
        assert_eq!(collection.films.len(), 2);
        assert_eq!(
            collection_for_film_id(first.id).unwrap().films[1].path,
            "https://cdn.example/2.m3u8"
        );
        assert_eq!(poster_file_name(first.id), poster_file_name(series.id));
        clear_collections();
    }

    #[test]
    fn cover_urls_are_remembered_for_the_whole_page() {
        let _ = &LOCK.lock();
        clear_collections();
        let video = sample_video(1);
        let series_id = maccms::series_film_id(&video.api_id, &video.id);
        let page = MacCmsPage {
            videos: vec![video],
            page: 1,
            page_count: 1,
            total: 1,
            posters: Vec::new(),
            poster_failures: 0,
        };
        let api = MacCmsApi {
            id: "mac-1".to_owned(),
            name: "测试源".to_owned(),
            url: "https://demo.example/api.php/provide/vod/".to_owned(),
        };
        register_cover_urls(&page, &[api]);
        let expected = (
            "https://img.example/a.jpg".to_owned(),
            "https://demo.example/".to_owned(),
        );
        assert_eq!(cover_source_for_film_id(&series_id), Some(expected.clone()));
        let episode = maccms::episode_film_id("mac-1", "100", 1);
        assert_eq!(cover_source_for_film_id(&episode), Some(expected));
        clear_collections();
        assert!(cover_source_for_film_id(&series_id).is_none());
    }

    #[test]
    fn single_episode_video_remains_playable_film() {
        let _ = &LOCK.lock();
        clear_collections();
        let video = sample_video(1);
        let series = series_film_for(&video);
        let film = video_to_film(&video);
        assert_eq!(film.id, series.id);
        assert_eq!(film.path, "https://cdn.example/1.m3u8");
        assert_eq!(film.res, "全2集");
        assert!(collection_for_film_id(film.id).is_none());
    }
}
