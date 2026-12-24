//! 本地配置持久化：设置开关、音量 / 静音 / 倍速、当前来源、插件启停、按影片记录的进度 / 收藏 / 书签、
//! 最近扫描目录与凭据槽位引用。
//!
//! - 存储位置：macOS `~/Library/Application Support/MoBanPlayer/state.json`；
//!   Windows `%APPDATA%\\MoBanPlayer\\state.json`；Linux `$XDG_CONFIG_HOME/moban-player/state.json`
//!   （未设置时为 `~/.config/moban-player/state.json`）。可用环境变量 `SHUTTER_CONFIG_DIR` 覆盖目录（测试 / 验收隔离）。
//! - 写入方式：先写同目录临时文件并 `sync_all`，再 `rename` 覆盖（Windows 上 rename 不能覆盖已存在文件时走备份替换）。
//! - 读取校验：文件缺失返回默认；损坏、无法读取或版本不受支持时回退默认并带提示；字段越界会被夹取。
//! - 凭据边界：`credential_slots` 仅保存密钥链条目的非敏感引用名（如 `jellyfin:default`），**不保存密码 / token 明文**。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::bilibili::BilibiliPrefs;
use super::danmaku::DanmakuSettings;
use super::douyin::DouyinPrefs;
use super::history::HistoryRecord;
use super::jellyfin::JellyfinPrefs;
use super::maccms::MacCmsPrefs;
use super::playback::{Settings, RATES, SIDE_MAX_W, SIDE_MIN_W};
use super::plugin::SourceId;
use super::smb::SmbPrefs;

pub const CONFIG_VERSION: u32 = 1;
const CONFIG_DIR_NAME: &str = "MoBanPlayer";
const CONFIG_DIR_NAME_UNIX: &str = "moban-player";
const CONFIG_FILE: &str = "state.json";

fn default_enabled() -> [bool; 9] {
    [true; 9]
}

/// 兼容旧版 4 / 5 / 6 / 7 / 8 项 `enabled` 配置：读到更短的数组时补齐为默认启用（新增来源默认启用）。
fn deserialize_enabled<'de, D>(deserializer: D) -> Result<[bool; 9], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let values = Vec::<bool>::deserialize(deserializer)?;
    let mut enabled = [true; 9];
    for (index, value) in values.into_iter().take(9).enumerate() {
        enabled[index] = value;
    }
    Ok(enabled)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    pub active_source: SourceId,
    /// 顺序与 `SourceId::ALL` 一致；第 0 项（本地）始终为 true。
    #[serde(default = "default_enabled", deserialize_with = "deserialize_enabled")]
    pub enabled: [bool; 9],
    pub settings: Settings,
    pub volume: u8,
    pub muted: bool,
    pub rate_index: usize,
    /// 右侧「放映队列 / 本片信息」面板宽度（像素）；0 表示默认宽度。
    pub side_width: f32,
    pub current_film: Option<String>,
    /// 影片 id → 播放位置（秒）。
    pub positions: BTreeMap<String, f64>,
    /// 已收藏影片 id。
    pub favorites: BTreeSet<String>,
    /// 影片 id → 书签数量。
    pub bookmarks: BTreeMap<String, u32>,
    pub recent_scan_dir: Option<String>,
    /// 本地片库扫描目录列表（支持多个文件夹）；为空时兼容旧版 `recent_scan_dir`。
    pub local_dirs: Vec<String>,
    /// 密钥链凭据槽位引用（只存非敏感名称，不存密码 / token）。
    pub credential_slots: BTreeMap<String, String>,
    /// Jellyfin 连接的非敏感信息（服务器地址、用户名、用户 ID、登录方式）；密钥存独立凭据文件。
    pub jellyfin: JellyfinPrefs,
    /// Emby 连接的非敏感信息（与 Jellyfin 分开保存，P4）。
    pub emby: JellyfinPrefs,
    /// Bilibili 登录的非敏感信息（UID、昵称，P5）；Cookie 存独立凭据文件。
    pub bilibili: BilibiliPrefs,
    /// 抖音登录的非敏感信息（uid、昵称，P8）；Cookie 存独立凭据文件。
    pub douyin: DouyinPrefs,
    /// 弹幕显示偏好（透明度、字号、按类型屏蔽）。
    pub danmaku: DanmakuSettings,
    /// 跨来源的全局播放记录（最近播放在前）。
    pub play_history: Vec<HistoryRecord>,
    /// SMB / 局域网共享配置（多个共享项；密码存独立凭据文件）。
    pub smb: SmbPrefs,
    /// 苹果 CMS 接口配置（支持多个 API）。
    pub maccms: MacCmsPrefs,
}

impl Default for AppConfig {
    fn default() -> Self {
        let plugin = super::plugin::PluginConfig::default();
        Self {
            version: CONFIG_VERSION,
            active_source: plugin.active,
            enabled: plugin.enabled,
            settings: Settings::default(),
            volume: 68,
            muted: false,
            rate_index: 0,
            side_width: 0.0,
            current_film: None,
            positions: BTreeMap::new(),
            favorites: BTreeSet::new(),
            bookmarks: BTreeMap::new(),
            recent_scan_dir: None,
            local_dirs: Vec::new(),
            credential_slots: BTreeMap::new(),
            jellyfin: JellyfinPrefs::default(),
            emby: JellyfinPrefs::default(),
            bilibili: BilibiliPrefs::default(),
            douyin: DouyinPrefs::default(),
            danmaku: DanmakuSettings::default(),
            play_history: Vec::new(),
            smb: SmbPrefs::default(),
            maccms: MacCmsPrefs::default(),
        }
    }
}

impl AppConfig {
    /// 当前生效的本地片库目录：优先使用 `local_dirs`，为空时回退旧版单目录 `recent_scan_dir`。
    pub fn local_directories(&self) -> Vec<String> {
        if !self.local_dirs.is_empty() {
            return self.local_dirs.clone();
        }
        self.recent_scan_dir.iter().cloned().collect()
    }

    /// 校验并规整字段：本地始终启用、停用的当前来源回退本地、音量与倍速夹到有效范围、
    /// 清理非法进度与非正书签。
    pub fn normalized(mut self) -> Self {
        self.version = CONFIG_VERSION;
        self.enabled[SourceId::Local.index()] = true;
        if !self.enabled[self.active_source.index()] {
            self.active_source = SourceId::Local;
        }
        self.volume = self.volume.min(100);
        self.rate_index = self.rate_index.min(RATES.len() - 1);
        self.side_width = if !self.side_width.is_finite() || self.side_width <= 0.0 {
            0.0
        } else {
            self.side_width.clamp(SIDE_MIN_W, SIDE_MAX_W)
        };
        self.positions
            .retain(|id, pos| !id.trim().is_empty() && pos.is_finite());
        for pos in self.positions.values_mut() {
            if *pos < 0.0 {
                *pos = 0.0;
            }
        }
        self.favorites.retain(|id| !id.trim().is_empty());
        self.bookmarks
            .retain(|id, count| !id.trim().is_empty() && *count > 0);
        self.recent_scan_dir = self
            .recent_scan_dir
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty());
        let mut seen = BTreeSet::new();
        self.local_dirs = self
            .local_dirs
            .into_iter()
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty() && seen.insert(d.clone()))
            .collect();
        self.credential_slots
            .retain(|slot, reference| !slot.trim().is_empty() && !reference.trim().is_empty());
        self.current_film = self
            .current_film
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        self.jellyfin = std::mem::take(&mut self.jellyfin).normalized();
        self.emby = std::mem::take(&mut self.emby).normalized();
        self.bilibili = std::mem::take(&mut self.bilibili).normalized();
        self.douyin = std::mem::take(&mut self.douyin).normalized();
        self.danmaku = self.danmaku.normalized();
        self.play_history
            .retain(|record| !record.film_id.trim().is_empty() && record.position.is_finite());
        for record in &mut self.play_history {
            record.film_id = record.film_id.trim().to_owned();
            if record.position < 0.0 {
                record.position = 0.0;
            }
        }
        self.play_history
            .sort_by_key(|record| std::cmp::Reverse(record.played_at));
        let mut seen_history = HashSet::new();
        self.play_history
            .retain(|record| seen_history.insert((record.source, record.film_id.clone())));
        self.smb = std::mem::take(&mut self.smb).normalized();
        self.maccms = std::mem::take(&mut self.maccms).normalized();
        self
    }
}

#[derive(Clone, Debug)]
pub struct LoadedConfig {
    pub config: AppConfig,
    pub warning: Option<String>,
    /// 配置文件是否存在（不存在时使用默认且不提示）。
    pub existed: bool,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
}

/// 用户配置目录（可用 `SHUTTER_CONFIG_DIR` 覆盖）。
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SHUTTER_CONFIG_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = home_dir() {
            return home
                .join("Library")
                .join("Application Support")
                .join(CONFIG_DIR_NAME);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(appdata).join(CONFIG_DIR_NAME);
        }
        if let Some(home) = home_dir() {
            return home.join("AppData").join("Roaming").join(CONFIG_DIR_NAME);
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join(CONFIG_DIR_NAME_UNIX);
        }
        if let Some(home) = home_dir() {
            return home.join(".config").join(CONFIG_DIR_NAME_UNIX);
        }
    }
    PathBuf::from(".").join(CONFIG_DIR_NAME_UNIX)
}

/// 配置文件完整路径（`<配置目录>/state.json`）。
pub fn state_file_path() -> PathBuf {
    config_dir().join(CONFIG_FILE)
}

pub fn load() -> LoadedConfig {
    load_from(&state_file_path())
}

pub fn load_from(path: &Path) -> LoadedConfig {
    let fallback = |warning: Option<String>, existed: bool| LoadedConfig {
        config: AppConfig::default(),
        warning,
        existed,
    };
    match fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<AppConfig>(&text) {
            Ok(cfg) if cfg.version == CONFIG_VERSION => LoadedConfig {
                config: cfg.normalized(),
                warning: None,
                existed: true,
            },
            Ok(cfg) => fallback(
                Some(format!("配置版本 {} 不受支持，已恢复默认设置", cfg.version)),
                true,
            ),
            Err(_) => fallback(Some("配置文件损坏，已恢复默认设置".to_owned()), true),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => fallback(None, false),
        Err(err) => fallback(Some(format!("无法读取配置：{err}，已恢复默认设置")), true),
    }
}

pub fn save(config: &AppConfig) -> Result<(), String> {
    save_to(&state_file_path(), config)
}

/// 原子写入配置：同目录临时文件 → `sync_all` → `rename` 覆盖。
pub fn save_to(path: &Path, config: &AppConfig) -> Result<(), String> {
    let normalized = config.clone().normalized();
    let json = serde_json::to_string_pretty(&normalized)
        .map_err(|err| format!("序列化配置失败：{err}"))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| format!("创建配置目录失败：{err}"))?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| CONFIG_FILE.to_owned());
    let tmp = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));
    let write_result = (|| -> Result<(), String> {
        let mut file = File::create(&tmp).map_err(|err| format!("创建临时配置失败：{err}"))?;
        file.write_all(json.as_bytes())
            .map_err(|err| format!("写入配置失败：{err}"))?;
        file.write_all(b"\n")
            .map_err(|err| format!("写入配置失败：{err}"))?;
        file.sync_all()
            .map_err(|err| format!("刷新配置失败：{err}"))?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first) => {
            // Windows 上 rename 不能覆盖已存在文件：先备份旧文件，再替换，失败时还原。
            let backup = parent.join(format!(".{file_name}.bak"));
            let had_old = path.exists();
            if had_old {
                if let Err(err) = fs::rename(path, &backup) {
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("替换配置失败：{err}（{first}）"));
                }
            }
            match fs::rename(&tmp, path) {
                Ok(()) => {
                    let _ = fs::remove_file(&backup);
                    Ok(())
                }
                Err(err) => {
                    if had_old {
                        let _ = fs::rename(&backup, path);
                    }
                    let _ = fs::remove_file(&tmp);
                    Err(format!("替换配置失败：{err}（{first}）"))
                }
            }
        }
    }
}
