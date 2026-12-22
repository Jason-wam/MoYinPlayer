//! 播放状态模型：当前影片、进度、播放/音量/字幕/倍速、播放设置与 Toast。
//!
//! 交互层只负责把用户动作翻译成 [`PlaybackAction`]；真正的状态变化集中在
//! [`PlaybackState::apply`]，方便 mock 时钟与后续真实解码共用同一套规则。

use serde::{Deserialize, Serialize};

use super::config::{AppConfig, CONFIG_VERSION};
use super::film::{self, chapter_at, format_clock, Chapter, Film, AUDIO_PLACEHOLDER};
use super::jellyfin::{self, JellyfinStatus};
use super::library::{LibraryCategory, LibraryEntry, LibraryOverlay};
use super::plugin::{self, SourceId};
use crate::media::jellyfin::{normalize_server_url, JellyfinAuthMode, ServerKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideTab {
    Queue,
    Info,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub hardware_decode: bool,
    pub auto_subtitle: bool,
    pub resume_position: bool,
    pub original_frame_rate: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hardware_decode: true,
            auto_subtitle: true,
            resume_position: true,
            original_frame_rate: false,
        }
    }
}

/// 当前打开的工具浮层（互斥，同一时刻最多一个）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Popover {
    Audio,
    Settings,
}

/// 播放设置弹层里的 4 个开关。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingKey {
    HardwareDecode,
    AutoSubtitle,
    ResumePosition,
    OriginalFrameRate,
}

impl SettingKey {
    pub const ALL: [Self; 4] = [
        Self::HardwareDecode,
        Self::AutoSubtitle,
        Self::ResumePosition,
        Self::OriginalFrameRate,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::HardwareDecode => "硬件解码",
            Self::AutoSubtitle => "自动加载字幕",
            Self::ResumePosition => "记忆播放位置",
            Self::OriginalFrameRate => "原帧率输出",
        }
    }

    pub const fn hint(self) -> &'static str {
        match self {
            Self::HardwareDecode => "VideoToolbox · 低功耗",
            Self::AutoSubtitle => "同名字幕文件优先",
            Self::ResumePosition => "退出时保存进度",
            Self::OriginalFrameRate => "23.976 fps 直通显示",
        }
    }
}

/// 音轨 / 字幕轨道选择。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Subtitle,
}

/// 左栏本地来源按钮的演示提示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    MountSource,
    MoviesFolder,
    ImportScan,
}

impl Notice {
    pub const fn text(self) -> &'static str {
        match self {
            Self::MountSource => "正在读取 Macintosh HD · 已挂载",
            Self::MoviesFolder => "Movies 文件夹 · 24 个视频文件",
            Self::ImportScan => "演示界面：已扫描 Movies 文件夹，新增 0 个文件",
        }
    }
}

/// 界面底部居中的临时提示；`shown_at` / `expires_at` 使用 egui 单调时间（秒）。
#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub message: String,
    pub shown_at: f64,
    pub expires_at: f64,
}

/// Toast 从出现到消失的总时长（与参考稿 2.1s 一致）。
pub const TOAST_SECS: f64 = 2.1;
/// Toast 淡入/淡出时长。
pub const TOAST_FADE_SECS: f64 = 0.24;

/// Jellyfin 连接对话框里的输入框。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JellyfinField {
    Server,
    Username,
    Secret,
}

impl JellyfinField {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Server => "服务器地址",
            Self::Username => "用户名",
            Self::Secret => "密码",
        }
    }

    pub const fn placeholder(self) -> &'static str {
        match self {
            Self::Server => "http://192.168.1.10:8096",
            Self::Username => "Jellyfin 用户名",
            Self::Secret => "Jellyfin 密码",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JellyfinMessageKind {
    Info,
    Success,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JellyfinFormMessage {
    pub kind: JellyfinMessageKind,
    pub text: String,
}

impl JellyfinFormMessage {
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            kind: JellyfinMessageKind::Info,
            text: text.into(),
        }
    }

    pub fn success(text: impl Into<String>) -> Self {
        Self {
            kind: JellyfinMessageKind::Success,
            text: text.into(),
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            kind: JellyfinMessageKind::Error,
            text: text.into(),
        }
    }
}

/// 媒体服务器连接配置表单（模态，Jellyfin / Emby 共用）。密码 / API Key 只存在于内存草稿中，不回填、不写入 state.json。
#[derive(Clone, Debug, PartialEq)]
pub struct JellyfinDialog {
    /// 对话框所属来源（Jellyfin / Emby），决定文案、校验与提交目标。
    pub source: SourceId,
    pub auth_mode: JellyfinAuthMode,
    pub server: String,
    pub username: String,
    pub secret: String,
    pub busy: bool,
    pub message: Option<JellyfinFormMessage>,
    /// 下一帧需要聚焦的输入框（打开时定位到第一个待填写项）。
    pub focus: Option<JellyfinField>,
}

impl JellyfinDialog {
    /// 打开 Jellyfin 连接对话框（保持 P3 以来的调用方式）。
    pub fn from_runtime() -> Self {
        Self::for_source(SourceId::Jellyfin)
    }

    /// 为指定媒体服务器来源打开连接对话框。
    pub fn for_source(source: SourceId) -> Self {
        let kind = source.server_kind().unwrap_or(ServerKind::Jellyfin);
        let prefs = jellyfin::prefs_for(kind);
        let status = jellyfin::status_for(kind);
        let message = match &status {
            JellyfinStatus::Connected { count, .. } if *count > 0 => Some(
                JellyfinFormMessage::success(format!("已连接 · 已同步 {count} 部影片")),
            ),
            JellyfinStatus::Connected { .. } => {
                Some(JellyfinFormMessage::info("已连接 · 尚未同步片库"))
            }
            JellyfinStatus::NeedsAuth { .. } => Some(JellyfinFormMessage::error(
                "登录已过期，请重新输入密码或 API Key 后同步",
            )),
            JellyfinStatus::Unconfigured => None,
        };
        let focus = if prefs.server_url.trim().is_empty() {
            JellyfinField::Server
        } else if prefs.auth_mode == JellyfinAuthMode::Password && prefs.username.trim().is_empty()
        {
            JellyfinField::Username
        } else {
            JellyfinField::Secret
        };
        Self {
            source,
            auth_mode: prefs.auth_mode,
            server: prefs.server_url,
            username: prefs.username,
            secret: String::new(),
            busy: false,
            message,
            focus: Some(focus),
        }
    }

    /// 所属服务器类型（Jellyfin / Emby）。
    pub fn server_kind(&self) -> ServerKind {
        self.source.server_kind().unwrap_or(ServerKind::Jellyfin)
    }

    /// 所属服务器展示名（Jellyfin / Emby）。
    pub fn server_name(&self) -> &'static str {
        self.server_kind().display_name()
    }

    /// 表单标题下的输入框占位文案（API Key 模式隐藏用户名）。
    pub fn secret_label(&self) -> &'static str {
        match self.auth_mode {
            JellyfinAuthMode::Password => "密码",
            JellyfinAuthMode::ApiKey => "API Key",
        }
    }

    pub fn secret_placeholder(&self) -> &'static str {
        let name = self.server_name();
        match self.auth_mode {
            JellyfinAuthMode::Password if name == "Emby" => "Emby 密码",
            JellyfinAuthMode::Password => "Jellyfin 密码",
            JellyfinAuthMode::ApiKey if name == "Emby" => "Emby API 密钥",
            JellyfinAuthMode::ApiKey => "Jellyfin API 密钥",
        }
    }

    /// 主按钮文案：已连接且密钥留空时为「同步片库」，否则「测试并同步」。
    pub fn submit_label(&self) -> &'static str {
        if self.busy {
            return "正在连接…";
        }
        if self.secret.trim().is_empty()
            && jellyfin::status_for(self.server_kind()) != JellyfinStatus::Unconfigured
        {
            "同步片库"
        } else {
            "测试并同步"
        }
    }

    pub fn set_message(&mut self, message: Option<JellyfinFormMessage>) {
        self.message = message;
    }
}

/// Bilibili 登录对话框阶段（P5）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BilibiliDialogStage {
    /// 正在生成登录二维码。
    Loading,
    /// 已展示二维码，等待扫码 / 手机确认。
    Qr,
    /// 二维码已过期，需要刷新。
    Expired,
    /// 已确认登录，正在同步个人片库。
    Syncing,
    /// 已登录（展示账号与已同步数量，可重新同步或退出登录）。
    LoggedIn,
    /// 二维码获取 / 登录同步失败，需要点击刷新重试。
    Failed,
}

/// Bilibili 扫码登录模态（叠加在插件面板之上）。Cookie 只由应用层写入独立凭据文件。
#[derive(Clone, Debug, PartialEq)]
pub struct BilibiliDialog {
    pub stage: BilibiliDialogStage,
    pub qr_url: Option<String>,
    pub qr_key: Option<String>,
    /// 手机已扫码、等待确认。
    pub scanned: bool,
    pub message: Option<JellyfinFormMessage>,
}

impl BilibiliDialog {
    /// 根据当前登录状态打开对话框：未登录 / 过期时进入二维码加载阶段。
    pub fn from_runtime() -> Self {
        match crate::model::bilibili::status() {
            crate::model::bilibili::BilibiliStatus::LoggedIn { uname, count, .. } => Self {
                stage: BilibiliDialogStage::LoggedIn,
                qr_url: None,
                qr_key: None,
                scanned: false,
                message: Some(if count > 0 {
                    JellyfinFormMessage::success(format!(
                        "已登录 · {uname} · 已同步 {count} 部视频"
                    ))
                } else {
                    JellyfinFormMessage::info(format!("已登录 · {uname} · 尚未同步片库"))
                }),
            },
            crate::model::bilibili::BilibiliStatus::Expired { .. } => Self {
                stage: BilibiliDialogStage::Loading,
                qr_url: None,
                qr_key: None,
                scanned: false,
                message: Some(JellyfinFormMessage::error("登录已过期，请重新扫码登录")),
            },
            crate::model::bilibili::BilibiliStatus::Unconfigured => Self {
                stage: BilibiliDialogStage::Loading,
                qr_url: None,
                qr_key: None,
                scanned: false,
                message: None,
            },
        }
    }

    /// 回到「正在生成二维码」状态（刷新 / 重新登录）。
    pub fn reset_to_loading(&mut self, message: Option<JellyfinFormMessage>) {
        self.stage = BilibiliDialogStage::Loading;
        self.qr_url = None;
        self.qr_key = None;
        self.scanned = false;
        self.message = message;
    }
}

/// 一次用户动作。UI 绘制时采集，帧末统一应用，避免绘制中途改状态导致同一帧前后不一致。
#[derive(Clone, Debug, PartialEq)]
pub enum PlaybackAction {
    TogglePlay,
    SelectFilm {
        index: usize,
        autoplay: bool,
    },
    StepFilm(i32),
    SeekTo(f64),
    /// 相对跳转（秒），S2 用于 ±10 秒按钮与方向键。
    SeekBy(i32),
    SetVolume(u8),
    ToggleMute,
    ToggleSubtitles,
    NextRate,
    /// 打开/收起工具浮层；再次触发同一个浮层会收起。
    TogglePopover(Popover),
    ClosePopover,
    SelectTrack {
        kind: TrackKind,
        index: usize,
    },
    ToggleSetting(SettingKey),
    ToggleFavorite,
    AddBookmark,
    ToggleImmersive,
    /// 键盘 ↑/↓ 调节音量（步进值，正数增大）。
    VolumeStep(i32),
    ShowNotice(Notice),
    /// 打开片库搜索 / 分类 Overlay（title 用于题头，如分类名或「搜索本地片库」）。
    OpenLibrary {
        category: LibraryCategory,
        title: &'static str,
    },
    CloseLibrary,
    /// 搜索框文本变化。
    SetLibraryQuery(String),
    /// 键盘 ↑/↓ 移动 Overlay 选中行。
    MoveLibrarySelection(i32),
    /// 载入 Overlay 选中的影片并关闭 Overlay（`usize` 为 `FILMS` 下标）。
    PlayLibraryFilm(usize),
    /// 激活 Overlay 当前列表的一行：影片直接播放，Jellyfin 文件夹/剧集/合集进入下一级。
    ActivateLibraryEntry(usize),
    /// 通过面包屑跳转到指定 Jellyfin 片库路径（空路径回到媒体库根）。
    SetLibraryPath(Vec<String>),
    /// Overlay 列表滚动偏移（像素）。
    SetLibraryScroll(f32),
    /// 首帧已把键盘焦点交给搜索框。
    FocusLibraryInput,
    /// 切换右栏「放映队列 / 本片信息」标签页。
    SetSideTab(SideTab),
    /// 单栏折叠布局的整页滚动偏移（像素）。
    SetPageScroll(f32),
    /// 单栏折叠布局里队列列表的滚动偏移（像素）。
    SetQueueScroll(f32),
    /// 打开 / 关闭「片库插件」管理面板。
    OpenPluginPanel,
    ClosePluginPanel,
    /// 切换当前片库来源（本地 / Jellyfin / Emby / Bilibili）。
    SwitchSource(SourceId),
    /// 启用 / 停用在线插件（本地片库不可停用）。
    TogglePlugin(SourceId),
    /// 展开某个来源的接入说明（P1 仅说明，P3–P5 接入真实配置/登录）。
    OpenPluginSetup(SourceId),
    /// 关闭 Jellyfin 连接配置对话框。
    CloseJellyfinDialog,
    /// 切换 Jellyfin 登录方式（账号密码 / API Key）。
    SetJellyfinAuthMode(JellyfinAuthMode),
    /// 修改 Jellyfin 表单某个输入框。
    SetJellyfinField(JellyfinField, String),
    /// 对话框首帧聚焦已完成。
    FocusJellyfinFieldDone,
    /// 提交 Jellyfin 连接表单（校验通过后由应用层发起后台连接）。
    SubmitJellyfinConfig,
    /// 清除已保存的 Jellyfin 连接（凭据、缓存与片库）。
    ClearJellyfinConnection,
    /// 关闭 Bilibili 登录对话框。
    CloseBilibiliDialog,
    /// 重新生成 Bilibili 登录二维码。
    RefreshBilibiliQr,
    /// 用已保存的登录凭据重新同步 Bilibili 个人片库。
    SyncBilibiliLibrary,
    /// 退出 Bilibili 登录并清除本地凭据、缓存与片库。
    ClearBilibiliLogin,
}

#[derive(Clone, Debug)]
pub struct PlaybackState {
    pub current: usize,
    /// 当前影片的播放位置（秒，保留小数以便 mock 时钟平滑推进）。
    pub position: f64,
    /// 每部影片各自记住的播放位置；切换影片时先存后取，对应参考稿的 `f.progress`。
    pub positions: Vec<f64>,
    pub playing: bool,
    pub volume: u8,
    pub muted: bool,
    pub subtitles: bool,
    pub rate_index: usize,
    pub side_tab: SideTab,
    pub audio_track: usize,
    pub subtitle_track: usize,
    pub favorites: Vec<bool>,
    /// 每部影片已添加的书签数（mock，不存具体时间点）。
    pub bookmarks: Vec<u32>,
    /// 当前影片可选音轨文案（演示数据为 DTS + 评论轨；真实影片按探测到的音轨流生成）。
    pub audio_labels: Vec<String>,
    /// 当前影片可选字幕文案（末项或唯一项为「关闭字幕」）。
    pub subtitle_labels: Vec<String>,
    /// 真实媒体播放时由引擎驱动的当前字幕文本（演示数据下始终为 None）。
    pub subtitle_text: Option<String>,
    pub settings: Settings,
    pub popover: Option<Popover>,
    pub immersive: bool,
    pub library: LibraryOverlay,
    /// 窄屏单栏布局的整页滚动偏移（宽屏下不使用）。
    pub page_scroll: f32,
    /// 窄屏队列列表（限高 420）的滚动偏移。
    pub queue_scroll: f32,
    /// 「片库插件」管理面板是否打开（模态）。
    pub plugins_open: bool,
    /// 插件面板底部当前展开的接入说明所属来源。
    pub plugin_hint: Option<SourceId>,
    /// Jellyfin 连接配置对话框（模态，叠加在插件面板之上）。
    pub jellyfin_dialog: Option<JellyfinDialog>,
    /// Bilibili 扫码登录对话框（模态，叠加在插件面板之上，P5）。
    pub bilibili_dialog: Option<BilibiliDialog>,
    pub toast: Option<Toast>,
}

pub const RATES: [f32; 5] = [1.0, 1.25, 1.5, 2.0, 0.75];
pub const AUDIO_TRACKS: [&str; 2] = ["DTS-HD MA 5.1 · 原声", "AAC 2.0 · 导演评论"];
pub const SUBTITLE_TRACKS: [&str; 2] = ["外挂字幕 · 简体中文", "关闭字幕"];

impl Default for PlaybackState {
    fn default() -> Self {
        let films = film::library();
        let positions: Vec<f64> = films.iter().map(|f| f.progress as f64).collect();
        let audio_labels: Vec<String> = AUDIO_TRACKS.iter().map(|l| (*l).to_owned()).collect();
        let subtitle_labels: Vec<String> =
            SUBTITLE_TRACKS.iter().map(|l| (*l).to_owned()).collect();
        Self {
            current: 0,
            position: positions.first().copied().unwrap_or(0.0),
            positions,
            playing: false,
            volume: 68,
            muted: false,
            subtitles: true,
            rate_index: 0,
            side_tab: SideTab::Queue,
            audio_track: 0,
            subtitle_track: 0,
            favorites: vec![false; films.len()],
            bookmarks: vec![0; films.len()],
            audio_labels,
            subtitle_labels,
            subtitle_text: None,
            settings: Settings::default(),
            popover: None,
            immersive: false,
            library: LibraryOverlay::default(),
            page_scroll: 0.0,
            queue_scroll: 0.0,
            plugins_open: false,
            plugin_hint: None,
            jellyfin_dialog: None,
            bilibili_dialog: None,
            toast: None,
        }
    }
}

impl PlaybackState {
    /// 按持久化配置恢复来源、插件启停、偏好、当前影片与按影片记录的进度 / 收藏 / 书签。
    /// 本地插件的 `active_source` 必须已启用，否则回退本地片库。
    pub fn from_config(cfg: &AppConfig) -> Self {
        plugin::restore(cfg.active_source, cfg.enabled);
        let mut state = Self::default();
        state.apply_saved(cfg);
        state
    }

    /// 把持久化配置里的用户偏好与按影片数据应用到当前片库（不改来源注册表）。
    pub fn apply_saved(&mut self, cfg: &AppConfig) {
        self.settings = cfg.settings.clone();
        self.volume = cfg.volume.min(100);
        self.muted = cfg.muted;
        self.rate_index = cfg.rate_index.min(RATES.len() - 1);
        let films = film::library();
        if films.is_empty() {
            return;
        }
        self.positions = films
            .iter()
            .map(|f| {
                cfg.positions
                    .get(f.id)
                    .copied()
                    .filter(|v| v.is_finite())
                    .unwrap_or(f.progress as f64)
                    .clamp(0.0, f.duration as f64)
            })
            .collect();
        self.favorites = films.iter().map(|f| cfg.favorites.contains(f.id)).collect();
        self.bookmarks = films
            .iter()
            .map(|f| cfg.bookmarks.get(f.id).copied().unwrap_or(0))
            .collect();
        self.current = cfg
            .current_film
            .as_deref()
            .and_then(|id| films.iter().position(|f| f.id == id))
            .unwrap_or(0)
            .min(films.len() - 1);
        self.position = self.positions.get(self.current).copied().unwrap_or(0.0);
    }

    /// 生成可落盘的配置快照（仅当前片库；`recent_scan_dir` 与凭据槽位由应用层补齐）。
    pub fn capture_config(&self) -> AppConfig {
        let pcfg = plugin::config();
        let films = film::library();
        let mut positions = std::collections::BTreeMap::new();
        let mut favorites = std::collections::BTreeSet::new();
        let mut bookmarks = std::collections::BTreeMap::new();
        for (i, film) in films.iter().enumerate() {
            let pos = if i == self.current {
                self.position
            } else {
                self.positions
                    .get(i)
                    .copied()
                    .unwrap_or(film.progress as f64)
            };
            positions.insert(
                film.id.to_owned(),
                if pos.is_finite() { pos.max(0.0) } else { 0.0 },
            );
            if self.favorites.get(i).copied().unwrap_or(false) {
                favorites.insert(film.id.to_owned());
            }
            let count = self.bookmarks.get(i).copied().unwrap_or(0);
            if count > 0 {
                bookmarks.insert(film.id.to_owned(), count);
            }
        }
        AppConfig {
            version: CONFIG_VERSION,
            active_source: pcfg.active,
            enabled: pcfg.enabled,
            settings: self.settings.clone(),
            volume: self.volume,
            muted: self.muted,
            rate_index: self.rate_index,
            current_film: films.get(self.current).map(|f| f.id.to_owned()),
            positions,
            favorites,
            bookmarks,
            recent_scan_dir: None,
            credential_slots: std::collections::BTreeMap::new(),
            jellyfin: jellyfin::prefs(),
            emby: jellyfin::prefs_for(ServerKind::Emby),
            bilibili: crate::model::bilibili::prefs(),
        }
    }

    pub fn film(&self) -> &'static Film {
        let films = film::library();
        &films[self.current.min(films.len().saturating_sub(1))]
    }

    pub fn film_count(&self) -> usize {
        film::library().len()
    }

    /// 切换片库来源并重建与新片库相关的播放 / 收藏 / 书签状态（保留设置、音量与倍速）。
    /// 返回是否真正切换了来源；停用的插件会被拒绝。
    pub fn switch_source(&mut self, source: SourceId) -> bool {
        if plugin::active() == source {
            return false;
        }
        if !plugin::set_active(source) {
            return false;
        }
        self.rebuild_for_library();
        true
    }

    /// 当前全局来源变更后，按新片库重建播放 / 收藏 / 书签等与片库长度相关的状态。
    fn rebuild_for_library(&mut self) {
        let films = film::library();
        self.current = 0;
        self.positions = films.iter().map(|f| f.progress as f64).collect();
        self.position = self.positions.first().copied().unwrap_or(0.0);
        self.playing = false;
        self.favorites = vec![false; films.len()];
        self.bookmarks = vec![0; films.len()];
        self.audio_track = 0;
        self.subtitle_track = 0;
        self.subtitles = true;
        self.subtitle_text = None;
        self.audio_labels = AUDIO_TRACKS.iter().map(|l| (*l).to_owned()).collect();
        self.subtitle_labels = SUBTITLE_TRACKS.iter().map(|l| (*l).to_owned()).collect();
        self.popover = None;
        self.library.close();
        self.page_scroll = 0.0;
        self.queue_scroll = 0.0;
    }

    pub fn duration(&self) -> f64 {
        self.film().duration as f64
    }

    pub fn rate(&self) -> f32 {
        RATES[self.rate_index.min(RATES.len() - 1)]
    }

    /// 倍速按钮文案（与参考稿一致：1.0× / 1.25× / 1.5× / 2× / 0.75×）。
    /// 元信息条当前音轨文案。
    pub fn audio_label(&self) -> String {
        if self.audio_labels.len() == 2 && self.audio_labels[1] == AUDIO_PLACEHOLDER {
            return match self.audio_track {
                0 => self.film().audio.to_owned(),
                _ => "AAC 2.0".to_owned(),
            };
        }
        self.audio_labels
            .get(self.audio_track)
            .or_else(|| self.audio_labels.first())
            .cloned()
            .unwrap_or_else(|| self.film().audio.to_owned())
    }

    /// 画面右上角声道徽章文案。
    pub fn audio_short(&self) -> String {
        let label = self.audio_label();
        if self.audio_track == 0
            && self.audio_labels.len() == 2
            && self.audio_labels[1] == AUDIO_PLACEHOLDER
        {
            return self
                .film()
                .audio
                .split_whitespace()
                .last()
                .unwrap_or("5.1")
                .to_owned();
        }
        label
            .rsplit([' ', '·'])
            .map(str::trim)
            .find(|part| !part.is_empty())
            .unwrap_or("2.0")
            .to_owned()
    }

    /// 添加书签按钮文案：默认与设计稿一致，已加书签后显示数量。
    pub fn bookmark_label(&self) -> String {
        let count = self.bookmarks[self.current];
        if count == 0 {
            "添加书签".to_owned()
        } else {
            format!("书签 · {count}")
        }
    }

    pub fn setting(&self, key: SettingKey) -> bool {
        match key {
            SettingKey::HardwareDecode => self.settings.hardware_decode,
            SettingKey::AutoSubtitle => self.settings.auto_subtitle,
            SettingKey::ResumePosition => self.settings.resume_position,
            SettingKey::OriginalFrameRate => self.settings.original_frame_rate,
        }
    }

    pub fn toggle_setting(&mut self, key: SettingKey) {
        let slot = match key {
            SettingKey::HardwareDecode => &mut self.settings.hardware_decode,
            SettingKey::AutoSubtitle => &mut self.settings.auto_subtitle,
            SettingKey::ResumePosition => &mut self.settings.resume_position,
            SettingKey::OriginalFrameRate => &mut self.settings.original_frame_rate,
        };
        *slot = !*slot;
    }

    pub fn rate_label(&self) -> String {
        let rate = self.rate();
        if (rate - 1.0).abs() < f32::EPSILON {
            "1.0×".to_owned()
        } else {
            format!("{rate}×")
        }
    }

    pub fn chapter(&self) -> (usize, &'static Chapter) {
        chapter_at(self.film(), self.position.floor() as u32)
    }

    pub fn progress_ratio(&self) -> f32 {
        let film = self.film();
        if film.duration == 0 {
            0.0
        } else {
            (self.position as f32 / film.duration as f32).clamp(0.0, 1.0)
        }
    }

    pub fn remaining(&self) -> u32 {
        (self.duration() - self.position).max(0.0).floor() as u32
    }

    /// 当前影片的片头缓冲比例：mock 阶段按 74% 展示，靠近片尾时收拢到进度。
    pub fn buffer_ratio(&self) -> f32 {
        (self.progress_ratio() + 0.38)
            .min(1.0)
            .max(self.progress_ratio())
    }

    /// 真实媒体引擎驱动的进度同步：更新当前位置并写回该片记住的位置。
    pub fn set_engine_position(&mut self, secs: f64) {
        self.position = if secs.is_finite() {
            secs.clamp(0.0, self.duration())
        } else {
            0.0
        };
        self.sync_position();
    }

    /// 把当前进度写回该片记住的位置。
    fn sync_position(&mut self) {
        if let Some(slot) = self.positions.get_mut(self.current) {
            *slot = self.position;
        }
    }

    /// mock 播放时钟：只有播放中才推进，按倍速累积，到片尾自动暂停。
    pub fn advance(&mut self, dt: f64) {
        if !self.playing {
            return;
        }
        let dt = dt.clamp(0.0, 0.25);
        let duration = self.duration();
        self.position = (self.position + dt * self.rate() as f64).min(duration);
        if self.position >= duration {
            self.position = duration;
            self.playing = false;
        }
        self.sync_position();
    }

    pub fn toggle_play(&mut self) {
        // 已播到结尾时再按播放，从头开始。
        if !self.playing && self.position >= self.duration() - 0.5 {
            self.position = 0.0;
        }
        self.playing = !self.playing;
        self.sync_position();
    }

    /// 切换影片：保存当前进度、载入目标影片上次进度；`autoplay` 为真时立即播放。
    pub fn select_film(&mut self, index: usize, autoplay: bool) {
        if index >= film::library().len() {
            return;
        }
        self.sync_position();
        if index != self.current {
            self.current = index;
            let duration = self.duration();
            self.position = self
                .positions
                .get(index)
                .copied()
                .unwrap_or(0.0)
                .clamp(0.0, duration);
        }
        // 目标影片停在结尾时，自动播放应从片头开始。
        if autoplay && self.position >= self.duration() - 0.5 {
            self.position = 0.0;
        }
        self.playing = autoplay;
        self.sync_position();
    }

    /// 放映队列：只包含当前影片所在目录 / Jellyfin 文件夹里的影片（当前片库中的全局下标）。
    /// 本地影片按文件系统父目录分组；Jellyfin 按媒体树同一父节点分组；网络单流退化为仅当前影片。
    pub fn queue_indices(&self) -> Vec<usize> {
        let films = film::library();
        if films.is_empty() {
            return Vec::new();
        }
        let current_index = self.current.min(films.len() - 1);
        let Some(current) = films.get(current_index) else {
            return Vec::new();
        };
        if film::active_source().server_kind().is_some() {
            if let Some(ids) = jellyfin::sibling_film_ids(current.id) {
                let queue: Vec<usize> = films
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| ids.iter().any(|id| id == item.id))
                    .map(|(index, _)| index)
                    .collect();
                if !queue.is_empty() {
                    return queue;
                }
            }
            return vec![current_index];
        }
        if film::using_remote_library() {
            return vec![current_index];
        }
        if let Some(dir) = std::path::Path::new(current.path).parent() {
            let queue: Vec<usize> = films
                .iter()
                .enumerate()
                .filter(|(_, item)| std::path::Path::new(item.path).parent() == Some(dir))
                .map(|(index, _)| index)
                .collect();
            if !queue.is_empty() {
                return queue;
            }
        }
        vec![current_index]
    }

    pub fn queue_count(&self) -> usize {
        self.queue_indices().len()
    }

    /// 上一部 / 下一部（在当前目录队列内循环），保持当前播放/暂停状态。
    pub fn step_film(&mut self, dir: i32) {
        let queue = self.queue_indices();
        if queue.is_empty() {
            return;
        }
        let pos = queue
            .iter()
            .position(|index| *index == self.current)
            .unwrap_or(0);
        let next = queue[(pos as i32 + dir).rem_euclid(queue.len() as i32) as usize];
        let autoplay = self.playing;
        self.select_film(next, autoplay);
    }

    pub fn seek_to(&mut self, secs: f64) {
        let duration = self.duration();
        let secs = if secs.is_finite() { secs } else { 0.0 };
        self.position = secs.clamp(0.0, duration);
        self.sync_position();
    }

    pub fn seek_by(&mut self, delta: f64) {
        self.seek_to(self.position + delta);
    }

    /// 设置音量；拖到 0 自动静音，从 0 拉起自动解除静音。
    pub fn set_volume(&mut self, volume: u8) {
        self.volume = volume.min(100);
        self.muted = self.volume == 0;
    }

    /// 点击喇叭：静音 / 恢复。恢复时回到静音前的音量；原音量为 0 则回到默认 68。
    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        if !self.muted && self.volume == 0 {
            self.volume = 68;
        }
    }

    pub fn toggle_subtitles(&mut self) {
        if self.subtitle_labels.len() >= 2 {
            self.subtitles = !self.subtitles;
            // 与音轨/字幕弹层里的「外挂字幕 / 关闭字幕」保持同一份状态。
            self.subtitle_track = if self.subtitles { 0 } else { 1 };
        } else {
            // 没有可渲染字幕的影片：保持关闭。
            self.subtitles = false;
            self.subtitle_track = 0;
        }
    }

    pub fn next_rate(&mut self) {
        self.rate_index = (self.rate_index + 1) % RATES.len();
    }

    pub fn show_toast(&mut self, message: impl Into<String>, now: f64) {
        self.toast = Some(Toast {
            message: message.into(),
            shown_at: now,
            expires_at: now + TOAST_SECS,
        });
    }

    pub fn active_toast(&self, now: f64) -> Option<&Toast> {
        self.toast.as_ref().filter(|toast| now < toast.expires_at)
    }

    /// 应用一个用户动作；`now` 为当前单调时间（秒），用于 Toast 计时。
    pub fn apply(&mut self, action: PlaybackAction, now: f64) {
        match action {
            PlaybackAction::TogglePlay => {
                self.toggle_play();
                let msg = if self.playing {
                    "正在播放"
                } else {
                    "已暂停"
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::SelectFilm { index, autoplay } => {
                self.select_film(index, autoplay);
                let cn = self.film().cn;
                let msg = if autoplay {
                    format!("正在播放《{cn}》")
                } else {
                    format!("已载入《{cn}》")
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::StepFilm(dir) => {
                self.step_film(dir);
                let cn = self.film().cn;
                self.show_toast(format!("已切换至《{cn}》"), now);
            }
            PlaybackAction::SeekTo(secs) => self.seek_to(secs),
            PlaybackAction::SeekBy(delta) => {
                self.seek_by(delta as f64);
                let label = if delta >= 0 { "前进" } else { "后退" };
                self.show_toast(format!("{label} {} 秒", delta.abs()), now);
            }
            PlaybackAction::SetVolume(volume) => self.set_volume(volume),
            PlaybackAction::VolumeStep(delta) => {
                let target = (self.volume as i32 + delta).clamp(0, 100) as u8;
                self.set_volume(target);
                let msg = if target == 0 {
                    "已静音".to_owned()
                } else {
                    format!("音量 {target}")
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::ToggleMute => {
                self.toggle_mute();
                let msg = if self.muted {
                    "已静音"
                } else {
                    "已恢复声音"
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::ToggleSubtitles => {
                self.toggle_subtitles();
                let msg = if self.subtitles {
                    "字幕已开启"
                } else {
                    "字幕已关闭"
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::NextRate => {
                self.next_rate();
                let label = self.rate_label();
                self.show_toast(format!("播放速度 {label}"), now);
            }
            PlaybackAction::TogglePopover(popover) => {
                self.popover = if self.popover == Some(popover) {
                    None
                } else {
                    Some(popover)
                };
            }
            PlaybackAction::ClosePopover => {
                self.popover = None;
            }
            PlaybackAction::SelectTrack { kind, index } => {
                match kind {
                    TrackKind::Audio => {
                        if let Some(label) = self.audio_labels.get(index).cloned() {
                            self.audio_track = index;
                            self.show_toast(format!("已选择：{label}"), now);
                        }
                    }
                    TrackKind::Subtitle => {
                        if let Some(label) = self.subtitle_labels.get(index).cloned() {
                            self.subtitle_track = index;
                            self.subtitles = self.subtitle_labels.len() >= 2
                                && index == self.subtitle_labels.len() - 2;
                            if !self.subtitles {
                                self.subtitle_text = None;
                            }
                            self.show_toast(format!("已选择：{label}"), now);
                        }
                    }
                }
                self.popover = None;
            }
            PlaybackAction::ToggleSetting(key) => {
                self.toggle_setting(key);
                let state = if self.setting(key) {
                    "已开启"
                } else {
                    "已关闭"
                };
                self.show_toast(format!("{}：{state}", key.label()), now);
            }
            PlaybackAction::ToggleFavorite => {
                if let Some(slot) = self.favorites.get_mut(self.current) {
                    *slot = !*slot;
                }
                let on = self.favorites.get(self.current).copied().unwrap_or(false);
                let msg = if on {
                    format!("已收藏《{}》", self.film().cn)
                } else {
                    "已取消收藏".to_owned()
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::AddBookmark => {
                if let Some(slot) = self.bookmarks.get_mut(self.current) {
                    *slot = slot.saturating_add(1);
                }
                let at = format_clock(self.position.floor() as u32);
                let cn = self.film().cn;
                self.show_toast(format!("已记住 {at} · {cn}"), now);
            }
            PlaybackAction::ToggleImmersive => {
                self.immersive = !self.immersive;
                let msg = if self.immersive {
                    "已进入沉浸模式"
                } else {
                    "已退出沉浸模式"
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::ShowNotice(notice) => {
                self.show_toast(notice.text(), now);
            }
            PlaybackAction::OpenLibrary { category, title } => {
                self.popover = None;
                self.library.open(category, title);
            }
            PlaybackAction::CloseLibrary => {
                self.library.close();
            }
            PlaybackAction::SetLibraryQuery(query) => {
                self.library.set_query(query);
            }
            PlaybackAction::MoveLibrarySelection(delta) => {
                let count = self.library.entries().len();
                self.library.move_selection(delta, count);
            }
            PlaybackAction::ActivateLibraryEntry(index) => {
                let entries = self.library.entries();
                match entries.get(index) {
                    Some(LibraryEntry::Folder { id, .. }) => self.library.navigate_into(id.clone()),
                    Some(LibraryEntry::Film(film)) => {
                        if let Some(film_index) = super::library::index_of(film) {
                            self.apply(PlaybackAction::PlayLibraryFilm(film_index), now);
                        }
                    }
                    None => {}
                }
            }
            PlaybackAction::SetLibraryPath(path) => {
                self.library.set_path(path);
            }
            PlaybackAction::PlayLibraryFilm(index) => {
                if index < film::library().len() {
                    // 与参考稿 selectFilm 一致：选中当前正在放映的影片不重载、保留播放状态；
                    // 换成其他影片则载入为暂停态并提示「已载入《X》」。
                    if index != self.current {
                        self.select_film(index, false);
                        let cn = self.film().cn;
                        self.show_toast(format!("已载入《{cn}》"), now);
                    }
                }
                self.library.close();
            }
            PlaybackAction::SetLibraryScroll(offset) => {
                self.library.scroll = offset;
                self.library.reveal = false;
            }
            PlaybackAction::FocusLibraryInput => {
                self.library.needs_focus = false;
            }
            PlaybackAction::SetSideTab(tab) => {
                self.side_tab = tab;
            }
            PlaybackAction::SetPageScroll(offset) => {
                self.page_scroll = offset.max(0.0);
            }
            PlaybackAction::SetQueueScroll(offset) => {
                self.queue_scroll = offset.max(0.0);
            }
            PlaybackAction::OpenPluginPanel => {
                self.popover = None;
                self.library.close();
                self.plugins_open = true;
                self.plugin_hint = None;
                self.jellyfin_dialog = None;
                self.bilibili_dialog = None;
            }
            PlaybackAction::ClosePluginPanel => {
                self.plugins_open = false;
                self.plugin_hint = None;
                self.jellyfin_dialog = None;
                self.bilibili_dialog = None;
            }
            PlaybackAction::SwitchSource(source) => {
                if !plugin::is_enabled(source) {
                    self.plugin_hint = Some(source);
                    self.show_toast(format!("{} 已停用，请在插件管理中启用", source.name()), now);
                } else if plugin::active() == source {
                    self.show_toast(format!("当前片库来源：{}", source.name()), now);
                } else {
                    self.switch_source(source);
                    self.show_toast(format!("已切换片库来源：{}", source.name()), now);
                }
            }
            PlaybackAction::TogglePlugin(source) => {
                if source.is_local() {
                    self.show_toast("本地片库始终启用", now);
                } else {
                    let was_active = plugin::active() == source;
                    let enabled = plugin::toggle(source);
                    if enabled {
                        self.show_toast(
                            format!("{}：{}", source.name(), plugin::status_short(source)),
                            now,
                        );
                    } else if was_active {
                        // toggle 已在全局注册表里把当前来源切回本地片库，这里重建片库相关状态。
                        self.rebuild_for_library();
                        self.plugin_hint = None;
                        if self
                            .jellyfin_dialog
                            .as_ref()
                            .is_some_and(|dialog| dialog.source == source)
                        {
                            self.jellyfin_dialog = None;
                        }
                        if source == SourceId::Bilibili {
                            self.bilibili_dialog = None;
                        }
                        self.show_toast(format!("已停用 {}，已切回本地片库", source.name()), now);
                    } else {
                        if self.plugin_hint == Some(source) {
                            self.plugin_hint = None;
                        }
                        if self
                            .jellyfin_dialog
                            .as_ref()
                            .is_some_and(|dialog| dialog.source == source)
                        {
                            self.jellyfin_dialog = None;
                        }
                        if source == SourceId::Bilibili {
                            self.bilibili_dialog = None;
                        }
                        self.show_toast(format!("{}：已停用", source.name()), now);
                    }
                }
            }
            PlaybackAction::OpenPluginSetup(source) => {
                if source.is_local() {
                    self.plugin_hint = None;
                    self.show_toast("本地片库已内置，可直接切换", now);
                } else if !plugin::is_enabled(source) {
                    self.plugin_hint = Some(source);
                    self.show_toast(format!("请先启用 {} 插件", source.name()), now);
                } else if source == SourceId::Jellyfin || source == SourceId::Emby {
                    self.plugin_hint = None;
                    self.bilibili_dialog = None;
                    self.jellyfin_dialog = Some(JellyfinDialog::for_source(source));
                } else if source == SourceId::Bilibili {
                    self.plugin_hint = None;
                    self.jellyfin_dialog = None;
                    self.bilibili_dialog = Some(BilibiliDialog::from_runtime());
                } else {
                    self.plugin_hint = Some(source);
                    self.show_toast("该来源已内置", now);
                }
            }
            PlaybackAction::CloseJellyfinDialog => {
                self.jellyfin_dialog = None;
            }
            PlaybackAction::SetJellyfinAuthMode(mode) => {
                if let Some(dialog) = self.jellyfin_dialog.as_mut() {
                    if !dialog.busy && dialog.auth_mode != mode {
                        dialog.auth_mode = mode;
                        dialog.message = None;
                        dialog.focus = Some(JellyfinField::Secret);
                    }
                }
            }
            PlaybackAction::SetJellyfinField(field, value) => {
                if let Some(dialog) = self.jellyfin_dialog.as_mut() {
                    if dialog.busy {
                        return;
                    }
                    match field {
                        JellyfinField::Server => dialog.server = value,
                        JellyfinField::Username => dialog.username = value,
                        JellyfinField::Secret => dialog.secret = value,
                    }
                    if dialog
                        .message
                        .as_ref()
                        .is_some_and(|m| m.kind == JellyfinMessageKind::Error)
                    {
                        dialog.message = None;
                    }
                }
            }
            PlaybackAction::FocusJellyfinFieldDone => {
                if let Some(dialog) = self.jellyfin_dialog.as_mut() {
                    dialog.focus = None;
                }
            }
            PlaybackAction::SubmitJellyfinConfig => {
                let Some(dialog_ref) = self.jellyfin_dialog.as_ref() else {
                    return;
                };
                if dialog_ref.busy {
                    self.show_toast("正在连接，请稍候…", now);
                    return;
                }
                let Some(dialog) = self.jellyfin_dialog.as_mut() else {
                    return;
                };
                let server = dialog.server.trim().to_owned();
                let username = dialog.username.trim().to_owned();
                let secret = dialog.secret.trim().to_owned();
                let mode = dialog.auth_mode;
                let kind = dialog.server_kind();
                let mut error: Option<(String, JellyfinField)> = None;
                if server.is_empty() {
                    error = Some(("请填写服务器地址".to_owned(), JellyfinField::Server));
                } else if let Err(err) = normalize_server_url(&server) {
                    error = Some((err.user_message(), JellyfinField::Server));
                } else if mode == JellyfinAuthMode::Password && username.is_empty() {
                    error = Some(("请填写用户名".to_owned(), JellyfinField::Username));
                } else if secret.is_empty()
                    && jellyfin::reusable_session_for(kind, &server, &username, mode).is_none()
                {
                    let msg = if mode == JellyfinAuthMode::Password {
                        "请填写密码"
                    } else {
                        "请填写 API Key"
                    };
                    error = Some((msg.to_owned(), JellyfinField::Secret));
                }
                if let Some((message, field)) = error {
                    dialog.busy = false;
                    dialog.message = Some(JellyfinFormMessage::error(message));
                    dialog.focus = Some(field);
                } else {
                    dialog.busy = true;
                    dialog.message = Some(JellyfinFormMessage::info(if secret.is_empty() {
                        "正在同步片库…"
                    } else {
                        "正在连接服务器并同步片库…"
                    }));
                }
            }
            PlaybackAction::ClearJellyfinConnection => {
                if let Some(dialog) = self.jellyfin_dialog.as_mut() {
                    dialog.secret.clear();
                    dialog.busy = false;
                    dialog.message = Some(JellyfinFormMessage::info("已清除保存的连接"));
                }
                self.plugin_hint = None;
            }
            PlaybackAction::CloseBilibiliDialog => {
                self.bilibili_dialog = None;
            }
            PlaybackAction::RefreshBilibiliQr => {
                if let Some(dialog) = self.bilibili_dialog.as_mut() {
                    if dialog.stage != BilibiliDialogStage::LoggedIn
                        && dialog.stage != BilibiliDialogStage::Syncing
                    {
                        dialog.reset_to_loading(Some(JellyfinFormMessage::info(
                            "正在生成登录二维码…",
                        )));
                    }
                }
            }
            PlaybackAction::SyncBilibiliLibrary => {
                let can_sync = crate::model::bilibili::status().is_logged_in()
                    && crate::model::bilibili::reusable_cookie().is_some();
                let Some(dialog) = self.bilibili_dialog.as_mut() else {
                    return;
                };
                if !can_sync {
                    dialog.message = Some(JellyfinFormMessage::error(
                        "登录已过期，请刷新二维码重新扫码登录",
                    ));
                    return;
                }
                if dialog.stage == BilibiliDialogStage::Syncing {
                    self.show_toast("正在同步 Bilibili 片库，请稍候…", now);
                    return;
                }
                dialog.stage = BilibiliDialogStage::Syncing;
                dialog.qr_url = None;
                dialog.qr_key = None;
                dialog.scanned = false;
                dialog.message = Some(JellyfinFormMessage::info("正在同步个人片库…"));
            }
            PlaybackAction::ClearBilibiliLogin => {
                if let Some(dialog) = self.bilibili_dialog.as_mut() {
                    dialog.reset_to_loading(Some(JellyfinFormMessage::info(
                        "已退出登录，正在生成新的登录二维码…",
                    )));
                }
                self.plugin_hint = None;
            }
        }
    }
}
