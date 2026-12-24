//! 播放状态模型：当前影片、进度、播放/音量/字幕/倍速、播放设置与 Toast。
//!
//! 交互层只负责把用户动作翻译成 [`PlaybackAction`]；真正的状态变化集中在
//! [`PlaybackState::apply`]，方便 mock 时钟与后续真实解码共用同一套规则。

use serde::{Deserialize, Serialize};

use super::config::{AppConfig, CONFIG_VERSION};
use super::danmaku::{DanmakuKind, DanmakuState};
use super::film::{self, chapter_at, format_clock, Chapter, Film, AUDIO_PLACEHOLDER};
use super::history;
use super::jellyfin::{self, JellyfinStatus};
use super::library::{
    BiliBrowse, BiliTab, DouyinBrowse, DouyinTab, LibraryCategory, LibraryEntry, LibraryOverlay,
};
use super::plugin::{self, SourceId};
use crate::media::bilibili::{BiliBrowsePage, BiliFeedRequest};
use crate::media::douyin::{DouyinBrowsePage, DouyinFeedRequest};
use crate::media::jellyfin::{normalize_server_url, JellyfinAuthMode, ServerKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideTab {
    Queue,
    Info,
}

/// 放映队列对应的分页浏览上下文：队列播到末尾时可继续拉取下一页。
#[derive(Clone, Debug)]
pub enum QueueFeed {
    Bilibili { browse: BiliBrowse, query: String },
    Douyin { browse: DouyinBrowse, query: String },
}

impl QueueFeed {
    pub fn source(&self) -> SourceId {
        match self {
            Self::Bilibili { .. } => SourceId::Bilibili,
            Self::Douyin { browse, .. } => {
                if browse.jingxuan_mode {
                    SourceId::DouyinJingxuan
                } else {
                    SourceId::Douyin
                }
            }
        }
    }

    pub fn bili_next_request(&mut self) -> Option<BiliFeedRequest> {
        let Self::Bilibili { browse, query } = self else {
            return None;
        };
        browse.request_more();
        let (request, _) = browse.next_request(query)?;
        browse.mark_loading(&request);
        Some(request)
    }

    pub fn bili_is_loading(&self) -> bool {
        match self {
            Self::Bilibili { browse, query } => browse.is_loading(query),
            Self::Douyin { .. } => false,
        }
    }

    pub fn douyin_next_request(&mut self) -> Option<DouyinFeedRequest> {
        let Self::Douyin { browse, query } = self else {
            return None;
        };
        browse.request_more();
        let (request, _) = browse.next_request(query)?;
        browse.mark_loading(&request);
        Some(request)
    }

    pub fn douyin_is_loading(&self) -> bool {
        match self {
            Self::Douyin { browse, query } => browse.is_loading(query),
            Self::Bilibili { .. } => false,
        }
    }

    pub fn commit_bili_page(
        &mut self,
        request: &BiliFeedRequest,
        page: &BiliBrowsePage,
    ) -> Option<Vec<Film>> {
        let Self::Bilibili { browse, query } = self else {
            return None;
        };
        browse.commit_page(request, page);
        Some(browse.current_films(query))
    }

    pub fn fail_bili(&mut self, request: &BiliFeedRequest, message: String) {
        if let Self::Bilibili { browse, .. } = self {
            browse.fail(request, message);
        }
    }

    pub fn commit_douyin_page(
        &mut self,
        request: &DouyinFeedRequest,
        page: &DouyinBrowsePage,
    ) -> Option<Vec<Film>> {
        let Self::Douyin { browse, query } = self else {
            return None;
        };
        browse.commit_page(request, page);
        Some(browse.current_films(query))
    }

    pub fn fail_douyin(&mut self, request: &DouyinFeedRequest, message: String) {
        if let Self::Douyin { browse, .. } = self {
            browse.fail(request, message);
        }
    }

    pub fn cancel_loading(&mut self) {
        match self {
            Self::Bilibili { browse, .. } => browse.cancel_loading(),
            Self::Douyin { browse, .. } => browse.cancel_loading(),
        }
    }
}

/// 画面缩放方式；默认「自适应宽度」。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoScaleMode {
    #[default]
    FitWidth,
    FitWindow,
    Fill,
}

impl VideoScaleMode {
    pub const ALL: [Self; 3] = [Self::FitWidth, Self::FitWindow, Self::Fill];

    pub const fn label(self) -> &'static str {
        match self {
            Self::FitWidth => "自适应宽度",
            Self::FitWindow => "适应窗口",
            Self::Fill => "铺满裁切",
        }
    }

    pub const fn hint(self) -> &'static str {
        match self {
            Self::FitWidth => "画面宽度铺满，保持比例",
            Self::FitWindow => "完整显示画面，四周留黑边",
            Self::Fill => "裁切铺满放映框",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub hardware_decode: bool,
    pub auto_subtitle: bool,
    pub resume_position: bool,
    pub original_frame_rate: bool,
    pub video_scale: VideoScaleMode,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hardware_decode: true,
            auto_subtitle: true,
            resume_position: true,
            original_frame_rate: false,
            video_scale: VideoScaleMode::FitWidth,
        }
    }
}

/// 当前打开的工具浮层（互斥，同一时刻最多一个）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Popover {
    Audio,
    Settings,
    Danmaku,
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

/// 抖音 Cookie 登录模态（叠加在插件面板之上）。Cookie 只由应用层写入独立凭据文件。
#[derive(Clone, Debug, PartialEq)]
pub struct DouyinDialog {
    /// 用户粘贴的浏览器 Cookie 原文（提交成功后清空，不留在界面状态里）。
    pub cookie: String,
    pub busy: bool,
    pub logged_in: bool,
    pub message: Option<JellyfinFormMessage>,
    pub focus: bool,
}

impl DouyinDialog {
    pub fn from_runtime() -> Self {
        match crate::model::douyin::status() {
            crate::model::douyin::DouyinStatus::LoggedIn { uid, nickname } => Self {
                cookie: String::new(),
                busy: false,
                logged_in: true,
                message: Some(JellyfinFormMessage::success(if uid.is_empty() {
                    format!("已登录 · {nickname}")
                } else {
                    format!("已登录 · {nickname}（UID {uid}）")
                })),
                focus: false,
            },
            crate::model::douyin::DouyinStatus::Expired { nickname } => Self {
                cookie: String::new(),
                busy: false,
                logged_in: false,
                message: Some(JellyfinFormMessage::error(format!(
                    "登录已过期（{nickname}），请重新粘贴 Cookie"
                ))),
                focus: true,
            },
            crate::model::douyin::DouyinStatus::Unconfigured => Self {
                cookie: String::new(),
                busy: false,
                logged_in: false,
                message: Some(JellyfinFormMessage::info(
                    "推荐与弹幕匿名可用；搜索、历史、收藏与进度同步需要登录 Cookie",
                )),
                focus: true,
            },
        }
    }
}

/// SMB 共享配置表单里的输入框。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SmbField {
    Name,
    Host,
    Share,
    Path,
    Username,
    Password,
}

impl SmbField {
    pub const ALL: [Self; 6] = [
        Self::Name,
        Self::Host,
        Self::Share,
        Self::Path,
        Self::Username,
        Self::Password,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Name => 0,
            Self::Host => 1,
            Self::Share => 2,
            Self::Path => 3,
            Self::Username => 4,
            Self::Password => 5,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Name => "显示名称",
            Self::Host => "主机地址",
            Self::Share => "共享名",
            Self::Path => "子目录",
            Self::Username => "用户名",
            Self::Password => "密码",
        }
    }

    pub const fn placeholder(self) -> &'static str {
        match self {
            Self::Name => "客厅 NAS（可选）",
            Self::Host => "192.168.1.20 或 nas.local",
            Self::Share => "留空自动发现，或填 D$",
            Self::Path => "movies（可选）",
            Self::Username => "留空为访客",
            Self::Password => "SMB 密码（可选）",
        }
    }
}

/// SMB / 局域网共享管理模态：上方列表管理多个共享项，下方表单添加或编辑当前共享。
/// 密码只存在于内存草稿中，提交时由应用层写入独立凭据文件，不回填、不写入 state.json。
#[derive(Clone, Debug, PartialEq)]
pub struct SmbDialog {
    /// 正在编辑已有共享项时为其 id；`None` 表示新增。
    pub editing_id: Option<String>,
    pub name: String,
    pub host: String,
    pub share: String,
    pub path: String,
    pub username: String,
    pub password: String,
    pub busy: bool,
    pub message: Option<JellyfinFormMessage>,
    pub focus: Option<SmbField>,
    /// 共享列表滚动起始项。
    pub list_offset: usize,
}

impl SmbDialog {
    /// 打开共享管理（默认停留在新增表单）。
    pub fn from_runtime() -> Self {
        let message = match crate::model::smb::status() {
            crate::model::smb::SmbStatus::Ready {
                shares,
                films,
                failed,
            } => {
                if failed > 0 {
                    Some(JellyfinFormMessage::info(format!(
                        "已连接 {shares} 个共享 · {films} 部影片 · {failed} 个失败"
                    )))
                } else {
                    Some(JellyfinFormMessage::success(format!(
                        "已连接 · {shares} 个共享 · {films} 部影片"
                    )))
                }
            }
            crate::model::smb::SmbStatus::Scanning => {
                Some(JellyfinFormMessage::info("正在连接共享并扫描影片…"))
            }
            crate::model::smb::SmbStatus::Failed { message } => {
                Some(JellyfinFormMessage::error(message))
            }
            _ => Some(JellyfinFormMessage::info(
                "可添加多个局域网 SMB 设备或共享文件夹；保存后自动挂载并扫描",
            )),
        };
        Self {
            editing_id: None,
            name: String::new(),
            host: String::new(),
            share: String::new(),
            path: String::new(),
            username: String::new(),
            password: String::new(),
            busy: matches!(
                crate::model::smb::status(),
                crate::model::smb::SmbStatus::Scanning
            ),
            message,
            focus: Some(SmbField::Host),
            list_offset: 0,
        }
    }

    /// 编辑已有共享项（密码不回填）。
    pub fn edit(share: &crate::model::smb::SmbShare) -> Self {
        Self {
            editing_id: Some(share.id.clone()),
            name: share.name.clone(),
            host: share.host.clone(),
            share: share.share.clone(),
            path: share.path.clone(),
            username: share.username.clone(),
            password: String::new(),
            busy: false,
            message: Some(JellyfinFormMessage::info(
                "如不修改密码请留空，将沿用已保存的密码",
            )),
            focus: Some(SmbField::Name),
            list_offset: 0,
        }
    }

    /// 表单里密码框的占位文案（编辑时提示沿用已保存密码）。
    pub fn password_placeholder(&self) -> &'static str {
        if self.editing_id.is_some() {
            "留空保持已保存的密码"
        } else {
            SmbField::Password.placeholder()
        }
    }

    pub fn submit_label(&self) -> &'static str {
        if self.busy {
            "正在连接…"
        } else if self.editing_id.is_some() {
            "保存并重新扫描"
        } else {
            "保存并扫描"
        }
    }

    /// 用当前草稿与给定 id 构造已校验的共享项。
    pub fn draft_share(&self, id: String) -> Result<crate::model::smb::SmbShare, String> {
        crate::model::smb::SmbShare {
            id,
            name: self.name.trim().to_owned(),
            host: self.host.trim().to_owned(),
            share: self.share.trim().to_owned(),
            path: self.path.trim().to_owned(),
            username: self.username.trim().to_owned(),
        }
        .validated()
    }
}

/// 苹果 CMS 接口管理对话框：左侧管理多个接口，右侧添加或编辑单个 API 地址。
#[derive(Clone, Debug, PartialEq)]
pub struct MacCmsDialog {
    /// 正在编辑已有接口时为其 id；`None` 表示新增。
    pub editing_id: Option<String>,
    pub name: String,
    pub url: String,
    pub message: Option<JellyfinFormMessage>,
    pub list_offset: usize,
}

impl MacCmsDialog {
    pub fn from_runtime() -> Self {
        let count = crate::model::maccms::prefs().apis.len();
        let message = if count == 0 {
            JellyfinFormMessage::info(
                "可添加多个苹果 CMS 接口；填写地址后即可按需浏览，兼容 JSON 与 XML 返回",
            )
        } else {
            JellyfinFormMessage::success(format!("已配置 {count} 个接口 · 在片库中进入接口浏览"))
        };
        Self {
            editing_id: None,
            name: String::new(),
            url: String::new(),
            message: Some(message),
            list_offset: 0,
        }
    }

    pub fn edit(api: &crate::model::maccms::MacCmsApi) -> Self {
        Self {
            editing_id: Some(api.id.clone()),
            name: api.name.clone(),
            url: api.url.clone(),
            message: Some(JellyfinFormMessage::info("修改后保存即可生效")),
            list_offset: 0,
        }
    }

    pub fn submit_label(&self) -> &'static str {
        if self.editing_id.is_some() {
            "保存修改"
        } else {
            "添加接口"
        }
    }

    pub fn draft_api(&self, id: String) -> Result<crate::model::maccms::MacCmsApi, String> {
        crate::model::maccms::MacCmsApi {
            id,
            name: self.name.trim().to_owned(),
            url: self.url.trim().to_owned(),
        }
        .validated()
    }
}

/// 本地片库目录配置对话框：草稿目录列表，支持添加多个文件夹，提交时写入本地片库配置并扫描。
#[derive(Clone, Debug, PartialEq)]
pub struct LocalDialog {
    pub dirs: Vec<String>,
}

impl LocalDialog {
    pub fn from_dirs(dirs: &[String]) -> Self {
        Self {
            dirs: dirs.to_vec(),
        }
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
    /// 打开 / 关闭弹幕显示（当前影片已加载的弹幕冻结在当前时间点）。
    ToggleDanmaku,
    /// 调整弹幕不透明度（20–100）。
    SetDanmakuOpacity(u8),
    /// 切换弹幕字号档位（0 小 / 1 标准 / 2 大）。
    SetDanmakuFontSize(u8),
    /// 调整弹幕显示区域（仅占画面顶部百分比，10–100）。
    SetDanmakuArea(u8),
    /// 调整弹幕密度（10–100）。
    SetDanmakuDensity(u8),
    /// 开关某类弹幕（滚动 / 顶部 / 底部）。
    ToggleDanmakuKind(DanmakuKind),
    NextRate,
    /// 打开/收起工具浮层；再次触发同一个浮层会收起。
    TogglePopover(Popover),
    ClosePopover,
    SelectTrack {
        kind: TrackKind,
        index: usize,
    },
    ToggleSetting(SettingKey),
    /// 切换画面缩放方式（自适应宽度 / 适应窗口 / 铺满裁切）。
    SetVideoScale(VideoScaleMode),
    ToggleFavorite,
    AddBookmark,
    ToggleImmersive,
    /// 切换「全窗口」播放：画面铺满应用窗口，控制面板悬浮在窗口中央。
    ToggleWindowFill,
    /// 打开 / 关闭画中画迷你窗口。
    TogglePip,
    /// 关闭画中画迷你窗口并回到主窗口（系统关闭按钮 / 迷你窗关闭按钮）。
    ClosePip,
    /// 键盘 ↑/↓ 调节音量（步进值，正数增大）。
    VolumeStep(i32),
    ShowNotice(Notice),
    /// 打开片库搜索 / 分类 Overlay（title 用于题头，如分类名或「搜索本地片库」）。
    OpenLibrary {
        category: LibraryCategory,
        title: &'static str,
    },
    CloseLibrary,
    /// 片库浏览器左侧切换本地片库分类。
    SetLibraryCategory(LibraryCategory),
    /// 搜索框文本变化。
    SetLibraryQuery(String),
    /// 手动提交搜索（回车或点击搜索按钮；B 站 / 红果短剧输入时不自动搜索）。
    SubmitLibrarySearch,
    /// 切换红果短剧推荐频道。
    SetHongguoChannel(usize),
    /// 重试红果短剧列表加载。
    HongguoRetry,
    /// 键盘 / 单击选中某张卡片（只更新详情，不立即播放）。
    SelectLibraryEntry(usize),
    /// 返回片库上一级（媒体服务器目录或 B 站分区）。
    LibraryBack,
    /// 键盘移动 Overlay 选中项。
    MoveLibrarySelection(i32),
    /// 直接播放 Overlay 选中的影片并关闭 Overlay（`usize` 为 `FILMS` 下标）。
    PlayLibraryFilm(usize),
    /// 激活 Overlay 当前列表的一行：影片直接播放，媒体库文件夹/剧集/合集进入下一级。
    ActivateLibraryEntry(usize),
    SetBiliTab(BiliTab),
    BiliBack,
    BiliRetry,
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
    /// 调整右侧「放映队列 / 本片信息」面板宽度（像素）。
    SetSideWidth(f32),
    /// 打开 / 关闭「片库插件」管理面板。
    OpenPluginPanel,
    ClosePluginPanel,
    /// 插件面板来源列表的滚动起始索引（窗口较矮时按行滚动）。
    SetPluginScroll(usize),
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
    /// 关闭抖音 Cookie 对话框。
    CloseDouyinDialog,
    /// 修改抖音 Cookie 输入内容。
    SetDouyinCookie(String),
    /// 抖音 Cookie 输入框首帧聚焦已完成。
    FocusDouyinDone,
    /// 提交并验证抖音 Cookie（由应用层发起后台校验）。
    SubmitDouyinCookie,
    /// 退出抖音登录并清除本地凭据。
    ClearDouyinLogin,
    /// 切换抖音 Overlay 顶部标签（推荐 / 历史 / 收藏）。
    SetDouyinTab(DouyinTab),
    /// 切换抖音精选分类（索引对应 `JINGXUAN_CATEGORIES`）。
    SetDouyinJingxuanCategory(usize),
    /// 重试抖音列表加载。
    DouyinRetry,
    /// 关闭 SMB / 局域网共享管理对话框。
    CloseSmbDialog,
    /// 修改 SMB 表单某个输入框。
    SetSmbField(SmbField, String),
    /// SMB 表单首帧聚焦已完成。
    FocusSmbFieldDone,
    /// 切换 SMB 表单为「新增共享」。
    NewSmbShare,
    /// 编辑指定 id 的 SMB 共享项。
    EditSmbShare(String),
    /// 删除指定 id 的 SMB 共享项。
    DeleteSmbShare(String),
    /// 重新连接已配置的 SMB 共享并扫描。
    RescanSmbShares,
    /// 停止正在进行的 SMB 连接与扫描。
    CancelSmbScan,
    /// 提交 SMB 共享表单（校验并写入运行时配置，由应用层保存凭据并发起扫描）。
    SubmitSmbShare,
    /// 关闭本地片库目录配置对话框。
    CloseLocalDialog,
    /// 打开系统文件夹选择器，向本地目录草稿添加一个或多个文件夹。
    BrowseLocalDir,
    /// 移除本地目录草稿中的指定项。
    RemoveLocalDir(usize),
    /// 提交本地片库目录列表（持久化并扫描所有目录）。
    SubmitLocalDirs,
    /// 滚动 SMB 共享列表（相对条数）。
    ScrollSmbList(i32),
    /// 关闭苹果 CMS 接口管理对话框。
    CloseMacCmsDialog,
    /// 苹果 CMS 接口对话框：切到新增表单。
    NewMacCmsApi,
    /// 苹果 CMS 接口对话框：编辑已有接口。
    EditMacCmsApi(String),
    /// 苹果 CMS 接口对话框：删除接口。
    DeleteMacCmsApi(String),
    /// 苹果 CMS 接口对话框：修改名称 / 地址。
    SetMacCmsName(String),
    SetMacCmsUrl(String),
    /// 苹果 CMS 接口对话框：保存当前草稿接口。
    SubmitMacCmsApi,
    /// 苹果 CMS 接口对话框：滚动接口列表（按行）。
    ScrollMacCmsList(i32),
    /// 片库浏览器按 SMB 共享筛选（None 表示全部共享）。
    SetSmbShareFilter(Option<String>),
    /// 点击播放器下方合集栏里的某一集（按影片 id）。
    PlayCollectionFilm(String),
    /// 横向合集栏滚动偏移（像素）。
    SetCollectionScroll(f32),
}

#[derive(Clone, Debug)]
pub struct PlaybackState {
    pub current: usize,
    /// 当前影片的播放位置（秒，保留小数以便 mock 时钟平滑推进）。
    pub position: f64,
    /// 每部影片各自记住的播放位置；切换影片时先存后取，对应参考稿的 `f.progress`。
    pub positions: Vec<f64>,
    pub playing: bool,
    /// 真实视频正在打开、解析直链或缓冲等待画面时置 true，界面在放映舞台显示 loading。
    pub video_loading: bool,
    /// 片库中双击红果短剧剧集后，等待后台拉取分集目录的剧集（series_id, 标题）。
    pub pending_hongguo_series: Option<(String, String)>,
    pub volume: u8,
    pub muted: bool,
    pub subtitles: bool,
    /// Bilibili 弹幕加载与显示状态（按当前影片归属）。
    pub danmaku: DanmakuState,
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
    /// 窗口内播放器模式：不进入系统全屏，但画面铺满窗口并使用悬浮控制面板。
    pub window_fill: bool,
    /// 画中画迷你窗口是否开启（置顶小窗与主窗口共享播放器与画面）。
    pub pip: bool,
    pub library: LibraryOverlay,
    /// 窄屏单栏布局的整页滚动偏移（宽屏下不使用）。
    pub page_scroll: f32,
    /// 窄屏队列列表（限高 420）的滚动偏移。
    pub queue_scroll: f32,
    /// 右侧面板宽度（像素）；0 表示使用默认宽度。
    pub side_width: f32,
    /// 请求下一次绘制时将放映队列滚动到当前播放条目（切换/开始播放时置位）。
    pub queue_reveal: bool,
    /// 显式放映队列（按影片 id 顺序；用于 Bilibili / 抖音分类、搜索、合集等无目录来源）。
    pub queue_ids: Option<Vec<String>>,
    /// 显式队列对应的分页浏览上下文；播到末尾时据此自动加载下一页。
    pub queue_feed: Option<QueueFeed>,
    /// 播放器下方横向合集栏的滚动偏移。
    pub collection_scroll: f32,
    /// 当前 Bilibili 视频所属合集（由播放解析缓存在应用层同步到这里）。
    pub collection: Option<super::collection::CollectionView>,
    /// 「片库插件」管理面板是否打开（模态）。
    pub plugins_open: bool,
    /// 插件面板底部当前展开的接入说明所属来源。
    pub plugin_hint: Option<SourceId>,
    /// 「片库插件」列表滚动后的首行来源索引（窗口偏矮时只展示可见行）。
    pub plugin_list_start: usize,
    /// Jellyfin 连接配置对话框（模态，叠加在插件面板之上）。
    pub jellyfin_dialog: Option<JellyfinDialog>,
    /// Bilibili 扫码登录对话框（模态，叠加在插件面板之上，P5）。
    pub bilibili_dialog: Option<BilibiliDialog>,
    /// 抖音 Cookie 登录对话框（模态，叠加在插件面板之上，P8）。
    pub douyin_dialog: Option<DouyinDialog>,
    /// SMB / 局域网共享管理对话框（模态，叠加在插件面板之上）。
    pub smb_dialog: Option<SmbDialog>,
    /// 苹果 CMS 接口管理对话框（模态，叠加在插件面板之上）。
    pub maccms_dialog: Option<MacCmsDialog>,
    /// 本地片库扫描目录（持久化到 config.local_dirs）。
    pub local_dirs: Vec<String>,
    /// 本地片库是否正在后台扫描（用于空片库时显示加载提示）。
    pub local_scanning: bool,
    /// 本地片库目录配置对话框（模态，叠加在插件面板之上）。
    pub local_dialog: Option<LocalDialog>,
    pub toast: Option<Toast>,
}

pub const RATES: [f32; 5] = [1.0, 1.25, 1.5, 2.0, 0.75];
/// 右侧面板可调宽度范围（像素）；0 表示自动使用当前布局的默认宽度。
pub const SIDE_MIN_W: f32 = 240.0;
pub const SIDE_MAX_W: f32 = 520.0;
pub const AUDIO_TRACKS: [&str; 2] = ["DTS-HD MA 5.1 · 原声", "AAC 2.0 · 导演评论"];
pub const SUBTITLE_TRACKS: [&str; 2] = ["外挂字幕 · 简体中文", "关闭字幕"];

impl Default for PlaybackState {
    fn default() -> Self {
        let films = film::library();
        let slots = films.len().max(1);
        let mut positions: Vec<f64> = films.iter().map(|f| f.progress as f64).collect();
        if positions.is_empty() {
            positions.push(0.0);
        }
        let audio_labels: Vec<String> = AUDIO_TRACKS.iter().map(|l| (*l).to_owned()).collect();
        let subtitle_labels: Vec<String> =
            SUBTITLE_TRACKS.iter().map(|l| (*l).to_owned()).collect();
        Self {
            current: 0,
            position: positions.first().copied().unwrap_or(0.0),
            positions,
            playing: false,
            video_loading: false,
            pending_hongguo_series: None,
            volume: 68,
            muted: false,
            subtitles: true,
            danmaku: DanmakuState::default(),
            rate_index: 0,
            side_tab: SideTab::Queue,
            audio_track: 0,
            subtitle_track: 0,
            favorites: vec![false; slots],
            bookmarks: vec![0; slots],
            audio_labels,
            subtitle_labels,
            subtitle_text: None,
            settings: Settings::default(),
            popover: None,
            immersive: false,
            window_fill: false,
            pip: false,
            library: LibraryOverlay::default(),
            page_scroll: 0.0,
            queue_scroll: 0.0,
            side_width: 0.0,
            queue_reveal: false,
            queue_ids: None,
            queue_feed: None,
            collection_scroll: 0.0,
            collection: None,
            plugins_open: false,
            plugin_hint: None,
            plugin_list_start: 0,
            jellyfin_dialog: None,
            bilibili_dialog: None,
            douyin_dialog: None,
            smb_dialog: None,
            maccms_dialog: None,
            local_dirs: Vec::new(),
            local_scanning: false,
            local_dialog: None,
            toast: None,
        }
    }
}

impl PlaybackState {
    /// 按持久化配置恢复来源、插件启停、偏好、当前影片与按影片记录的进度 / 收藏 / 书签。
    /// 本地插件的 `active_source` 必须已启用，否则回退本地片库。
    pub fn from_config(cfg: &AppConfig) -> Self {
        plugin::restore(cfg.active_source, cfg.enabled);
        history::restore(cfg.play_history.clone());
        let mut state = Self::default();
        state.apply_saved(cfg);
        state
    }

    /// 把持久化配置里的用户偏好与按影片数据应用到当前片库（不改来源注册表）。
    pub fn apply_saved(&mut self, cfg: &AppConfig) {
        self.settings = cfg.settings.clone();
        self.danmaku.settings = cfg.danmaku.normalized();
        self.volume = cfg.volume.min(100);
        self.muted = cfg.muted;
        self.rate_index = cfg.rate_index.min(RATES.len() - 1);
        self.local_dirs = cfg.local_directories();
        self.side_width = cfg.side_width;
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
        let current = cfg
            .current_film
            .as_deref()
            .and_then(|id| films.iter().position(|f| f.id == id))
            .unwrap_or(0);
        self.current = if films.is_empty() {
            0
        } else {
            current.min(films.len() - 1)
        };
        self.position = self.positions.get(self.current).copied().unwrap_or(0.0);
    }

    /// 生成可落盘的配置快照（仅当前片库；`recent_scan_dir` 与凭据槽位由应用层补齐）。
    pub fn capture_config(&self) -> AppConfig {
        let pcfg = plugin::config();
        let films = film::library();
        if let Some(current) = films.get(self.current) {
            // 仅更新已写入全局播放记录的影片进度，不把未播放过的影片加进记录。
            history::update_position(current.id, pcfg.active, self.position);
        }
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
            local_dirs: self.local_dirs.clone(),
            side_width: self.side_width,
            credential_slots: std::collections::BTreeMap::new(),
            jellyfin: jellyfin::prefs(),
            emby: jellyfin::prefs_for(ServerKind::Emby),
            bilibili: crate::model::bilibili::prefs(),
            douyin: crate::model::douyin::prefs(),
            danmaku: self.danmaku.settings,
            play_history: history::records(),
            smb: crate::model::smb::prefs(),
            maccms: crate::model::maccms::prefs(),
        }
    }

    pub fn film(&self) -> &'static Film {
        let films = film::library();
        if films.is_empty() {
            if film::active_source() == SourceId::Hongguo {
                return &film::EMPTY_FILM;
            }
            if film::active_source() == SourceId::Local {
                return &film::LOCAL_EMPTY_FILM;
            }
            if film::active_source() == SourceId::Smb {
                return &film::SMB_EMPTY_FILM;
            }
            if film::active_source() == SourceId::AppleCms {
                return &film::EMPTY_FILM;
            }
            return &film::FILMS[0];
        }
        &films[self.current.min(films.len() - 1)]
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
        let slots = films.len().max(1);
        self.current = 0;
        self.positions = films.iter().map(|f| f.progress as f64).collect();
        if self.positions.is_empty() {
            self.positions.push(0.0);
        }
        self.position = self.positions.first().copied().unwrap_or(0.0);
        self.playing = false;
        self.favorites = vec![false; slots];
        self.bookmarks = vec![0; slots];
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
        self.queue_reveal = false;
        self.queue_ids = None;
        self.queue_feed = None;
        self.collection_scroll = 0.0;
        self.collection = None;
        self.pending_hongguo_series = None;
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

    /// 把当前播放中的影片写入跨来源全局播放记录。
    fn record_play_start(&self) {
        history::record_start(self.film(), plugin::active(), self.position);
    }

    pub fn toggle_play(&mut self) {
        if film::library().is_empty() {
            self.playing = false;
            return;
        }
        let was_playing = self.playing;
        // 已播到结尾时再按播放，从头开始。
        if !self.playing && self.position >= self.duration() - 0.5 {
            self.position = 0.0;
        }
        self.playing = !self.playing;
        if self.playing && !was_playing {
            self.queue_reveal = true;
            self.record_play_start();
        }
        self.sync_position();
    }

    /// 切换影片：保存当前进度、载入目标影片上次进度；`autoplay` 为真时立即播放。
    pub fn select_film(&mut self, index: usize, autoplay: bool) {
        if index >= film::library().len() {
            return;
        }
        self.queue_reveal = true;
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
        if autoplay {
            self.record_play_start();
        }
        self.sync_position();
    }

    /// 确保 per-film 状态数组与当前运行期片库等长（追加浏览影片后扩展）。
    fn ensure_runtime_capacity(&mut self) {
        let films = film::library();
        let len = films.len();
        if self.positions.len() < len {
            for film in &films[self.positions.len()..] {
                self.positions.push(film.progress as f64);
                self.favorites.push(false);
                self.bookmarks.push(0);
            }
        }
        self.positions.truncate(len);
        self.favorites.truncate(len);
        self.bookmarks.truncate(len);
        if len > 0 && self.current >= len {
            self.current = len - 1;
            self.position = self.positions.get(self.current).copied().unwrap_or(0.0);
        }
    }

    /// 把浏览列表影片追加进当前来源运行期片库（不重置应用记忆的播放位置等字段）。
    fn append_runtime_films(&mut self, source: SourceId, films: &[Film]) {
        let mut library = film::library().to_vec();
        let mut changed = false;
        for film in films {
            if !library.iter().any(|item| item.id == film.id) {
                library.push(*film);
                changed = true;
            }
        }
        if changed {
            if source.is_local() {
                film::install_library(library);
            } else {
                film::install_source_library(source, library);
            }
        }
        self.ensure_runtime_capacity();
    }

    /// 把按需加载回来的影片追加进指定来源的片库，并扩展播放进度等 per-film 数组。
    pub fn extend_source_library(&mut self, source: SourceId, films: &[Film]) {
        self.append_runtime_films(source, films);
    }

    /// 用当前浏览列表建立显式放映队列；`feed` 保存分页上下文供播到末尾时继续加载。
    pub fn install_browse_queue(
        &mut self,
        source: SourceId,
        films: &[Film],
        feed: Option<QueueFeed>,
    ) {
        self.append_runtime_films(source, films);
        let mut ids: Vec<String> = Vec::new();
        for film in films {
            if !ids.iter().any(|id| id == film.id) {
                ids.push(film.id.to_owned());
            }
        }
        self.queue_ids = Some(ids);
        self.queue_feed = feed;
        self.collection_scroll = 0.0;
    }

    /// 把分页加载回来的新列表追加进运行期片库与显式队列（按 id 去重）。
    fn extend_browse_queue(&mut self, source: SourceId, films: &[Film]) {
        self.append_runtime_films(source, films);
        let Some(ids) = self.queue_ids.as_mut() else {
            return;
        };
        for film in films {
            if !ids.iter().any(|id| id == film.id) {
                ids.push(film.id.to_owned());
            }
        }
    }

    /// 当前显式队列里的下一部（不循环）；用于自然播完后的自动连播。
    pub fn next_queue_index(&self) -> Option<usize> {
        let queue = self.queue_indices();
        let pos = queue.iter().position(|index| *index == self.current)?;
        queue.get(pos + 1).copied()
    }

    /// 当前队列是否来自仍可分页的浏览列表（Bilibili / 抖音）。
    pub fn queue_feed_source(&self) -> Option<SourceId> {
        self.queue_feed.as_ref().map(QueueFeed::source)
    }

    pub fn queue_request_bili_more(&mut self) -> Option<BiliFeedRequest> {
        self.queue_feed.as_mut()?.bili_next_request()
    }

    pub fn queue_bili_loading(&self) -> bool {
        self.queue_feed
            .as_ref()
            .is_some_and(QueueFeed::bili_is_loading)
    }

    pub fn queue_commit_bili_page(
        &mut self,
        request: &BiliFeedRequest,
        page: &BiliBrowsePage,
    ) -> bool {
        let films = self
            .queue_feed
            .as_mut()
            .and_then(|feed| feed.commit_bili_page(request, page));
        if let Some(films) = films {
            self.extend_browse_queue(SourceId::Bilibili, &films);
            true
        } else {
            false
        }
    }

    pub fn cancel_queue_feed_loading(&mut self) {
        if let Some(feed) = self.queue_feed.as_mut() {
            feed.cancel_loading();
        }
    }

    pub fn queue_fail_bili(&mut self, request: &BiliFeedRequest, message: String) {
        if let Some(feed) = self.queue_feed.as_mut() {
            feed.fail_bili(request, message);
        }
    }

    pub fn queue_request_douyin_more(&mut self) -> Option<DouyinFeedRequest> {
        self.queue_feed.as_mut()?.douyin_next_request()
    }

    pub fn queue_douyin_loading(&self) -> bool {
        self.queue_feed
            .as_ref()
            .is_some_and(QueueFeed::douyin_is_loading)
    }

    pub fn queue_commit_douyin_page(
        &mut self,
        request: &DouyinFeedRequest,
        page: &DouyinBrowsePage,
    ) -> bool {
        let source = self
            .queue_feed
            .as_ref()
            .map(QueueFeed::source)
            .unwrap_or(SourceId::Douyin);
        let films = self
            .queue_feed
            .as_mut()
            .and_then(|feed| feed.commit_douyin_page(request, page));
        if let Some(films) = films {
            self.extend_browse_queue(source, &films);
            true
        } else {
            false
        }
    }

    pub fn queue_fail_douyin(&mut self, request: &DouyinFeedRequest, message: String) {
        if let Some(feed) = self.queue_feed.as_mut() {
            feed.fail_douyin(request, message);
        }
    }

    /// 放映队列：显式浏览列表优先；否则只包含当前影片所在目录 / Jellyfin 文件夹里的影片（当前片库中的全局下标）。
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
        if let Some(ids) = &self.queue_ids {
            if ids.iter().any(|id| id == current.id) {
                let mut queue = Vec::new();
                for id in ids {
                    if let Some(index) = films.iter().position(|item| item.id == id.as_str()) {
                        if !queue.contains(&index) {
                            queue.push(index);
                        }
                    }
                }
                if !queue.is_empty() {
                    return queue;
                }
            }
        }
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

    /// 从全局播放记录进入播放：切回原来源、安装影片并按记录进度续播。
    fn play_history_entry(&mut self, index: usize, now: f64) {
        let Some(record) = history::record(index) else {
            return;
        };
        let source = record.source;
        let Some(film) = history::film(index) else {
            return;
        };
        if !plugin::is_enabled(source) {
            self.show_toast(format!("{} 已停用，请在插件管理中启用", source.name()), now);
            return;
        }
        if plugin::active() != source && !self.switch_source(source) {
            return;
        }
        self.append_runtime_films(source, &[*film]);
        let Some(film_index) = super::library::index_of(film) else {
            return;
        };
        let resume = if film.duration > 0 {
            record.position.clamp(0.0, film.duration as f64)
        } else {
            record.position.max(0.0)
        };
        self.positions[film_index] = resume;
        self.select_film(film_index, true);
        if self.current == film_index {
            self.position = resume;
            self.playing = true;
            self.queue_reveal = true;
            self.sync_position();
            self.record_play_start();
        }
        self.queue_ids = Some(vec![film.id.to_owned()]);
        self.queue_feed = None;
        self.collection_scroll = 0.0;
        self.library.close();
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
                // 开始 / 暂停 / 继续播放保持安静，不弹 Toast。
                self.toggle_play();
            }
            PlaybackAction::SelectFilm { index, autoplay } => {
                self.select_film(index, autoplay);
                if !autoplay {
                    let cn = self.film().cn;
                    self.show_toast(format!("已载入《{cn}》"), now);
                }
            }
            PlaybackAction::StepFilm(dir) => {
                let was_playing = self.playing;
                self.step_film(dir);
                if !was_playing {
                    let cn = self.film().cn;
                    self.show_toast(format!("已切换至《{cn}》"), now);
                }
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
            PlaybackAction::ToggleDanmaku => {
                self.danmaku.enabled = !self.danmaku.enabled;
                let msg = if self.danmaku.enabled {
                    "弹幕已开启"
                } else {
                    "弹幕已关闭"
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::SetDanmakuOpacity(opacity) => {
                self.danmaku.settings.opacity =
                    opacity.clamp(crate::model::danmaku::DANMAKU_OPACITY_MIN, 100);
            }
            PlaybackAction::SetDanmakuFontSize(index) => {
                self.danmaku.settings.font_size = index.min(2);
                let label = self.danmaku.settings.font_label();
                self.show_toast(format!("弹幕字号：{label}"), now);
            }
            PlaybackAction::SetDanmakuArea(area) => {
                self.danmaku.settings.area = crate::model::danmaku::snap_layout_percent(area);
            }
            PlaybackAction::SetDanmakuDensity(density) => {
                self.danmaku.settings.density = crate::model::danmaku::snap_layout_percent(density);
            }
            PlaybackAction::ToggleDanmakuKind(kind) => {
                let next = !self.danmaku.settings.allows_kind(kind);
                self.danmaku.settings.set_kind(kind, next);
                let msg = if next {
                    format!("{}：已显示", kind.label())
                } else {
                    format!("{}：已隐藏", kind.label())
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
            PlaybackAction::SetVideoScale(mode) => {
                self.settings.video_scale = mode;
                self.show_toast(format!("画面缩放：{}", mode.label()), now);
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
                    "已进入全屏播放"
                } else {
                    "已退出全屏播放"
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::ToggleWindowFill => {
                if self.immersive {
                    self.immersive = false;
                    self.window_fill = true;
                } else {
                    self.window_fill = !self.window_fill;
                }
                let msg = if self.window_fill {
                    "已进入全窗口播放"
                } else {
                    "已退出全窗口播放"
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::TogglePip => {
                self.pip = !self.pip;
                if self.pip {
                    // 画中画本身是置顶小窗；如果主窗口正处于沉浸全屏，先退回窗口模式。
                    self.immersive = false;
                }
                let msg = if self.pip {
                    "已打开画中画"
                } else {
                    "已关闭画中画"
                };
                self.show_toast(msg, now);
            }
            PlaybackAction::ClosePip => {
                self.pip = false;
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
            PlaybackAction::SetLibraryCategory(category) => {
                self.library.set_category(category);
            }
            PlaybackAction::SelectLibraryEntry(index) => {
                let count = self.library.entries().len();
                self.library.select(index, count);
            }
            PlaybackAction::LibraryBack => {
                self.library.go_back();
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
                        if self.library.global_history_mode() {
                            if let Some(index) = history::index_of_film(film.id) {
                                self.play_history_entry(index, now);
                                return;
                            }
                        }
                        let source = film::active_source();
                        let hongguo_series = (source == SourceId::Hongguo)
                            .then(|| crate::media::hongguo::parse_series_film_id(film.id))
                            .flatten()
                            .map(|series_id| (series_id.to_owned(), **film));
                        if let Some((series_id, series_film)) = hongguo_series {
                            let films: Vec<Film> = entries
                                .iter()
                                .filter_map(|entry| match entry {
                                    LibraryEntry::Film(item) => Some(**item),
                                    _ => None,
                                })
                                .collect();
                            let films = if films.iter().any(|item| item.id == series_film.id) {
                                films
                            } else {
                                vec![series_film]
                            };
                            self.install_browse_queue(SourceId::Hongguo, &films, None);
                            self.pending_hongguo_series =
                                Some((series_id, series_film.cn.to_owned()));
                            self.playing = true;
                            self.video_loading = true;
                            self.library.close();
                            return;
                        }
                        if matches!(
                            source,
                            SourceId::Bilibili | SourceId::Douyin | SourceId::DouyinJingxuan
                        ) {
                            let films: Vec<Film> = entries
                                .iter()
                                .filter_map(|entry| match entry {
                                    LibraryEntry::Film(item) => Some(**item),
                                    _ => None,
                                })
                                .collect();
                            let films = if films.iter().any(|item| item.id == film.id) {
                                films
                            } else {
                                vec![**film]
                            };
                            let query = self.library.query.trim().to_owned();
                            let feed = if source == SourceId::Bilibili {
                                let has_feed =
                                    !query.is_empty() || self.library.bili.tab != BiliTab::Library;
                                has_feed.then(|| QueueFeed::Bilibili {
                                    browse: self.library.bili.clone(),
                                    query: query.clone(),
                                })
                            } else {
                                Some(QueueFeed::Douyin {
                                    browse: self.library.douyin.clone(),
                                    query,
                                })
                            };
                            self.install_browse_queue(source, &films, feed);
                        }
                        if source == SourceId::AppleCms {
                            if !film.path.trim().is_empty()
                                || super::maccms::collection_for_film_id(film.id).is_some()
                            {
                                let films: Vec<Film> = entries
                                    .iter()
                                    .filter_map(|entry| match entry {
                                        LibraryEntry::Film(item) => Some(**item),
                                        _ => None,
                                    })
                                    .collect();
                                let films = if films.iter().any(|item| item.id == film.id) {
                                    films
                                } else {
                                    vec![**film]
                                };
                                // 列表里是多集剧集的系列条目：用第 1 集条目替换当前队列后直接起播。
                                if let Some(collection) =
                                    super::maccms::collection_for_film_id(film.id)
                                {
                                    if let Some(first) = collection.films.first().copied() {
                                        self.install_browse_queue(
                                            SourceId::AppleCms,
                                            &collection.films,
                                            None,
                                        );
                                        if let Some(index) = super::library::index_of(&first) {
                                            self.apply(PlaybackAction::PlayLibraryFilm(index), now);
                                        }
                                        return;
                                    }
                                }
                                self.install_browse_queue(SourceId::AppleCms, &films, None);
                            } else {
                                self.show_toast("该条目缺少播放地址，无法播放", now);
                                return;
                            }
                        }
                        if let Some(film_index) = super::library::index_of(film) {
                            self.apply(PlaybackAction::PlayLibraryFilm(film_index), now);
                        }
                    }
                    Some(LibraryEntry::BiliCategory { rid, name }) => {
                        self.library.bili.select_category(*rid, name.clone());
                        self.library.selected = 0;
                        self.library.scroll = 0.0;
                        self.library.reveal = false;
                    }
                    Some(LibraryEntry::BiliMore) => {
                        if self.library.maccms_mode() {
                            self.library.maccms.request_more();
                        } else if self.library.hongguo_mode() {
                            self.library.hongguo.request_more();
                        } else if self.library.douyin_mode() {
                            self.library.douyin.request_more();
                        } else {
                            self.library.bili.request_more();
                        }
                    }
                    Some(LibraryEntry::BiliStatus { retry: true, .. }) => {
                        if self.library.maccms_mode() {
                            self.library.maccms.retry();
                        } else if self.library.hongguo_mode() {
                            self.library.hongguo.retry();
                        } else if self.library.douyin_mode() {
                            self.library.douyin.retry();
                        } else {
                            self.library.bili.retry();
                        }
                    }
                    Some(LibraryEntry::BiliStatus { retry: false, .. }) => {}
                    None => {}
                }
            }
            PlaybackAction::SubmitLibrarySearch => {
                self.library.submit_search();
            }
            PlaybackAction::SetHongguoChannel(index) => {
                self.library.set_hongguo_channel(index);
                self.library.query.clear();
                self.library.search_submitted = false;
            }
            PlaybackAction::HongguoRetry => {
                self.library.hongguo.retry();
            }
            PlaybackAction::SetBiliTab(tab) => {
                self.library.bili.set_tab(tab);
                self.library.selected = 0;
                self.library.scroll = 0.0;
                self.library.reveal = false;
            }
            PlaybackAction::BiliBack => {
                self.library.bili.back_to_categories();
                self.library.selected = 0;
                self.library.scroll = 0.0;
                self.library.reveal = false;
            }
            PlaybackAction::BiliRetry => {
                self.library.bili.retry();
            }
            PlaybackAction::SetDouyinTab(tab) => {
                self.library.douyin.set_tab(tab);
                self.library.selected = 0;
                self.library.scroll = 0.0;
                self.library.reveal = false;
            }
            PlaybackAction::SetDouyinJingxuanCategory(index) => {
                self.library.douyin.set_jingxuan_category(index);
                self.library.selected = 0;
                self.library.scroll = 0.0;
                self.library.reveal = false;
            }
            PlaybackAction::DouyinRetry => {
                self.library.douyin.retry();
            }
            PlaybackAction::SetLibraryPath(path) => {
                self.library.set_path(path);
            }
            PlaybackAction::SetSmbShareFilter(share) => {
                self.library.set_smb_share(share);
            }
            PlaybackAction::PlayLibraryFilm(index) => {
                if index < film::library().len() {
                    self.queue_reveal = true;
                    // 片库中双击或点击「播放」：直接开始播放；当前影片继续/从头播放，
                    // 不弹出「已载入」或开始播放 Toast。
                    self.select_film(index, true);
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
                self.queue_reveal = false;
            }
            PlaybackAction::SetSideWidth(width) => {
                self.side_width = if width.is_finite() {
                    width.clamp(SIDE_MIN_W, SIDE_MAX_W)
                } else {
                    0.0
                };
            }
            PlaybackAction::SetCollectionScroll(offset) => {
                self.collection_scroll = offset.max(0.0);
            }
            PlaybackAction::PlayCollectionFilm(film_id) => {
                let collection = self
                    .collection
                    .clone()
                    .filter(|view| view.films.iter().any(|film| film.id == film_id.as_str()))
                    .or_else(|| super::bilibili::collection_for_film_id(&film_id))
                    .or_else(|| super::douyin::collection_for_film_id(&film_id))
                    .or_else(|| super::hongguo::collection_for_film_id(&film_id))
                    .or_else(|| super::maccms::collection_for_film_id(&film_id));
                if let Some(collection) = collection {
                    let source = collection.source;
                    let films = collection.films;
                    self.install_browse_queue(source, &films, None);
                    if let Some(index) = film::library()
                        .iter()
                        .position(|item| item.id == film_id.as_str())
                    {
                        if index != self.current {
                            self.select_film(index, true);
                        } else {
                            self.playing = true;
                            self.queue_reveal = true;
                            self.record_play_start();
                        }
                    }
                }
            }
            PlaybackAction::OpenPluginPanel => {
                self.popover = None;
                self.library.close();
                self.plugins_open = true;
                self.plugin_hint = None;
                self.plugin_list_start = SourceId::ALL
                    .iter()
                    .position(|source| *source == plugin::active())
                    .unwrap_or(0);
                self.jellyfin_dialog = None;
                self.bilibili_dialog = None;
                self.douyin_dialog = None;
                self.smb_dialog = None;
                self.local_dialog = None;
                self.maccms_dialog = None;
            }
            PlaybackAction::ClosePluginPanel => {
                self.plugins_open = false;
                self.plugin_hint = None;
                self.plugin_list_start = 0;
                self.jellyfin_dialog = None;
                self.bilibili_dialog = None;
                self.douyin_dialog = None;
                self.smb_dialog = None;
                self.local_dialog = None;
                self.maccms_dialog = None;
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
                        if matches!(source, SourceId::Douyin | SourceId::DouyinJingxuan) {
                            self.douyin_dialog = None;
                        }
                        if source == SourceId::Smb {
                            self.smb_dialog = None;
                        }
                        if source == SourceId::AppleCms {
                            self.maccms_dialog = None;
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
                        if matches!(source, SourceId::Douyin | SourceId::DouyinJingxuan) {
                            self.douyin_dialog = None;
                        }
                        if source == SourceId::Smb {
                            self.smb_dialog = None;
                        }
                        if source == SourceId::AppleCms {
                            self.maccms_dialog = None;
                        }
                        self.show_toast(format!("{}：已停用", source.name()), now);
                    }
                }
            }
            PlaybackAction::SetPluginScroll(start) => {
                self.plugin_list_start = start.min(SourceId::ALL.len().saturating_sub(1));
            }
            PlaybackAction::OpenPluginSetup(source) => {
                if source.is_local() {
                    self.plugin_hint = None;
                    self.jellyfin_dialog = None;
                    self.bilibili_dialog = None;
                    self.douyin_dialog = None;
                    self.smb_dialog = None;
                    self.maccms_dialog = None;
                    self.local_dialog = Some(LocalDialog::from_dirs(&self.local_dirs));
                } else if !plugin::is_enabled(source) {
                    self.plugin_hint = Some(source);
                    self.show_toast(format!("请先启用 {} 插件", source.name()), now);
                } else if source == SourceId::Jellyfin || source == SourceId::Emby {
                    self.plugin_hint = None;
                    self.bilibili_dialog = None;
                    self.douyin_dialog = None;
                    self.smb_dialog = None;
                    self.maccms_dialog = None;
                    self.local_dialog = None;
                    self.jellyfin_dialog = Some(JellyfinDialog::for_source(source));
                } else if source == SourceId::Bilibili {
                    self.plugin_hint = None;
                    self.jellyfin_dialog = None;
                    self.douyin_dialog = None;
                    self.smb_dialog = None;
                    self.local_dialog = None;
                    self.maccms_dialog = None;
                    self.bilibili_dialog = Some(BilibiliDialog::from_runtime());
                } else if matches!(source, SourceId::Douyin | SourceId::DouyinJingxuan) {
                    self.plugin_hint = None;
                    self.jellyfin_dialog = None;
                    self.bilibili_dialog = None;
                    self.smb_dialog = None;
                    self.local_dialog = None;
                    self.maccms_dialog = None;
                    self.douyin_dialog = Some(DouyinDialog::from_runtime());
                } else if source == SourceId::Smb {
                    self.plugin_hint = None;
                    self.jellyfin_dialog = None;
                    self.bilibili_dialog = None;
                    self.douyin_dialog = None;
                    self.local_dialog = None;
                    self.smb_dialog = Some(SmbDialog::from_runtime());
                } else if source == SourceId::AppleCms {
                    self.plugin_hint = None;
                    self.jellyfin_dialog = None;
                    self.bilibili_dialog = None;
                    self.douyin_dialog = None;
                    self.smb_dialog = None;
                    self.local_dialog = None;
                    self.maccms_dialog = Some(MacCmsDialog::from_runtime());
                } else {
                    self.plugin_hint = Some(source);
                    self.show_toast("该来源已内置", now);
                }
            }
            PlaybackAction::CloseLocalDialog => {
                self.local_dialog = None;
            }
            PlaybackAction::BrowseLocalDir => {}
            PlaybackAction::RemoveLocalDir(index) => {
                if let Some(dialog) = self.local_dialog.as_mut() {
                    if index < dialog.dirs.len() {
                        dialog.dirs.remove(index);
                    }
                }
            }
            PlaybackAction::SubmitLocalDirs => {
                if let Some(dialog) = self.local_dialog.take() {
                    let mut cleaned: Vec<String> = Vec::new();
                    for dir in &dialog.dirs {
                        let dir = dir.trim().to_owned();
                        if !dir.is_empty() && !cleaned.contains(&dir) {
                            cleaned.push(dir);
                        }
                    }
                    if cleaned.is_empty() {
                        self.local_dialog = Some(dialog);
                        self.show_toast("请至少添加一个本地视频文件夹", now);
                    } else {
                        self.local_dirs = cleaned;
                    }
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
            PlaybackAction::CloseDouyinDialog => {
                self.douyin_dialog = None;
            }
            PlaybackAction::SetDouyinCookie(value) => {
                if let Some(dialog) = self.douyin_dialog.as_mut() {
                    if !dialog.busy {
                        dialog.cookie = value.clone();
                        dialog.focus = false;
                    }
                }
            }
            PlaybackAction::FocusDouyinDone => {
                if let Some(dialog) = self.douyin_dialog.as_mut() {
                    dialog.focus = false;
                }
            }
            PlaybackAction::SubmitDouyinCookie => {
                if let Some(dialog) = self.douyin_dialog.as_mut() {
                    if dialog.busy {
                        return;
                    }
                    let cookie = dialog.cookie.trim().to_owned();
                    if cookie.is_empty() {
                        dialog.message = Some(JellyfinFormMessage::error(
                            "请粘贴浏览器 Cookie 后再验证登录",
                        ));
                        return;
                    }
                    dialog.busy = true;
                    dialog.message = Some(JellyfinFormMessage::info("正在验证 Cookie…"));
                }
            }
            PlaybackAction::ClearDouyinLogin => {
                if let Some(dialog) = self.douyin_dialog.as_mut() {
                    dialog.cookie.clear();
                    dialog.busy = false;
                    dialog.logged_in = false;
                    dialog.message = Some(JellyfinFormMessage::info("已退出抖音登录"));
                }
                self.plugin_hint = None;
            }
            PlaybackAction::CloseSmbDialog => {
                self.smb_dialog = None;
            }
            PlaybackAction::SetSmbField(field, value) => {
                if let Some(dialog) = self.smb_dialog.as_mut() {
                    if dialog.busy {
                        return;
                    }
                    match field {
                        SmbField::Name => dialog.name = value,
                        SmbField::Host => dialog.host = value,
                        SmbField::Share => dialog.share = value,
                        SmbField::Path => dialog.path = value,
                        SmbField::Username => dialog.username = value,
                        SmbField::Password => dialog.password = value,
                    }
                    dialog.focus = None;
                    dialog.message = None;
                }
            }
            PlaybackAction::FocusSmbFieldDone => {
                if let Some(dialog) = self.smb_dialog.as_mut() {
                    dialog.focus = None;
                }
            }
            PlaybackAction::NewSmbShare => {
                if self.smb_dialog.as_ref().is_some_and(|dialog| dialog.busy) {
                    return;
                }
                self.smb_dialog = Some(SmbDialog::from_runtime());
            }
            PlaybackAction::EditSmbShare(id) => {
                if self.smb_dialog.as_ref().is_some_and(|dialog| dialog.busy) {
                    return;
                }
                let prefs = crate::model::smb::prefs();
                if let Some(share) = prefs.share(&id) {
                    self.smb_dialog = Some(SmbDialog::edit(share));
                }
            }
            PlaybackAction::DeleteSmbShare(id) => {
                if self.smb_dialog.as_ref().is_some_and(|dialog| dialog.busy) {
                    return;
                }
                let mut prefs = crate::model::smb::prefs();
                let before = prefs.shares.len();
                prefs.shares.retain(|share| share.id != id);
                if prefs.shares.len() == before {
                    return;
                }
                let max = prefs.shares.len().saturating_sub(1);
                crate::model::smb::set_prefs(prefs);
                if let Some(dialog) = self.smb_dialog.as_mut() {
                    dialog.list_offset = dialog.list_offset.min(max);
                    if dialog.editing_id.as_deref() == Some(id.as_str()) {
                        dialog.editing_id = None;
                        dialog.name.clear();
                        dialog.host.clear();
                        dialog.share.clear();
                        dialog.path.clear();
                        dialog.username.clear();
                        dialog.password.clear();
                        dialog.focus = Some(SmbField::Host);
                    }
                    dialog.message = Some(JellyfinFormMessage::info("已删除共享，正在更新片库…"));
                }
            }
            PlaybackAction::RescanSmbShares => {
                let Some(dialog) = self.smb_dialog.as_mut() else {
                    return;
                };
                if dialog.busy {
                    return;
                }
                if crate::model::smb::prefs().is_empty() {
                    dialog.message = Some(JellyfinFormMessage::error("请先添加一个 SMB 共享"));
                    return;
                }
                crate::model::smb::mark_scanning();
                dialog.busy = true;
                dialog.message = Some(JellyfinFormMessage::info("正在连接 SMB 共享并扫描影片…"));
            }
            PlaybackAction::CancelSmbScan => {
                let scanning = crate::model::smb::status()
                    == crate::model::smb::SmbStatus::Scanning
                    || self.smb_dialog.as_ref().is_some_and(|dialog| dialog.busy);
                if scanning {
                    crate::model::smb::mark_stopped();
                    if let Some(dialog) = self.smb_dialog.as_mut() {
                        dialog.busy = false;
                        dialog.message = Some(JellyfinFormMessage::info("已停止连接扫描"));
                    }
                }
            }
            PlaybackAction::ScrollSmbList(delta) => {
                if let Some(dialog) = self.smb_dialog.as_mut() {
                    let max = crate::model::smb::prefs().shares.len().saturating_sub(1);
                    let next = (dialog.list_offset as i32 + delta).clamp(0, max as i32);
                    dialog.list_offset = next as usize;
                }
            }
            PlaybackAction::SubmitSmbShare => {
                let Some(dialog) = self.smb_dialog.as_ref() else {
                    return;
                };
                if dialog.busy {
                    return;
                }
                let mut prefs = crate::model::smb::prefs();
                let id = dialog
                    .editing_id
                    .clone()
                    .unwrap_or_else(|| crate::model::smb::next_share_id(&prefs));
                let is_new = !prefs.shares.iter().any(|share| share.id == id);
                if is_new && prefs.shares.len() >= crate::model::smb::MAX_SHARES {
                    if let Some(dialog) = self.smb_dialog.as_mut() {
                        dialog.message = Some(JellyfinFormMessage::error(format!(
                            "最多添加 {} 个共享项",
                            crate::model::smb::MAX_SHARES
                        )));
                    }
                    return;
                }
                match dialog.draft_share(id.clone()) {
                    Ok(share) => {
                        if let Some(existing) = prefs.shares.iter_mut().find(|item| item.id == id) {
                            *existing = share.clone();
                        } else {
                            prefs.shares.push(share.clone());
                        }
                        crate::model::smb::set_prefs(prefs);
                        crate::model::smb::mark_scanning();
                        if let Some(dialog) = self.smb_dialog.as_mut() {
                            dialog.editing_id = Some(id);
                            dialog.name = share.name;
                            dialog.host = share.host;
                            dialog.share = share.share;
                            dialog.path = share.path;
                            dialog.username = share.username;
                            dialog.busy = true;
                            dialog.focus = None;
                            dialog.message =
                                Some(JellyfinFormMessage::info("正在连接共享并扫描影片…"));
                        }
                    }
                    Err(err) => {
                        if let Some(dialog) = self.smb_dialog.as_mut() {
                            dialog.message = Some(JellyfinFormMessage::error(err));
                        }
                    }
                }
            }
            PlaybackAction::CloseMacCmsDialog => {
                self.maccms_dialog = None;
            }
            PlaybackAction::NewMacCmsApi => {
                self.maccms_dialog = Some(MacCmsDialog::from_runtime());
            }
            PlaybackAction::EditMacCmsApi(id) => {
                let prefs = crate::model::maccms::prefs();
                if let Some(api) = prefs.api(&id) {
                    self.maccms_dialog = Some(MacCmsDialog::edit(api));
                }
            }
            PlaybackAction::DeleteMacCmsApi(id) => {
                let mut prefs = crate::model::maccms::prefs();
                let before = prefs.apis.len();
                prefs.apis.retain(|api| api.id != id);
                if prefs.apis.len() == before {
                    return;
                }
                let max = prefs.apis.len().saturating_sub(1);
                crate::model::maccms::set_prefs(prefs);
                if self.library.maccms.api_id.as_deref() == Some(id.as_str()) {
                    self.library.maccms.back_to_root();
                }
                if let Some(dialog) = self.maccms_dialog.as_mut() {
                    dialog.list_offset = dialog.list_offset.min(max);
                    if dialog.editing_id.as_deref() == Some(id.as_str()) {
                        dialog.editing_id = None;
                        dialog.name.clear();
                        dialog.url.clear();
                    }
                    dialog.message = Some(JellyfinFormMessage::info("已删除接口"));
                }
            }
            PlaybackAction::SetMacCmsName(value) => {
                if let Some(dialog) = self.maccms_dialog.as_mut() {
                    dialog.name = value;
                    dialog.message = None;
                }
            }
            PlaybackAction::SetMacCmsUrl(value) => {
                if let Some(dialog) = self.maccms_dialog.as_mut() {
                    dialog.url = value;
                    dialog.message = None;
                }
            }
            PlaybackAction::ScrollMacCmsList(delta) => {
                if let Some(dialog) = self.maccms_dialog.as_mut() {
                    let max = crate::model::maccms::prefs().apis.len().saturating_sub(1);
                    let next = (dialog.list_offset as i32 + delta).clamp(0, max as i32);
                    dialog.list_offset = next as usize;
                }
            }
            PlaybackAction::SubmitMacCmsApi => {
                let Some(dialog) = self.maccms_dialog.as_ref() else {
                    return;
                };
                let mut prefs = crate::model::maccms::prefs();
                let id = dialog
                    .editing_id
                    .clone()
                    .unwrap_or_else(|| crate::model::maccms::next_api_id(&prefs));
                let is_new = !prefs.apis.iter().any(|api| api.id == id);
                if is_new && prefs.apis.len() >= crate::model::maccms::MAX_APIS {
                    if let Some(dialog) = self.maccms_dialog.as_mut() {
                        dialog.message = Some(JellyfinFormMessage::error(format!(
                            "最多添加 {} 个接口",
                            crate::model::maccms::MAX_APIS
                        )));
                    }
                    return;
                }
                match dialog.draft_api(id.clone()) {
                    Ok(api) => {
                        if let Some(existing) = prefs.apis.iter_mut().find(|item| item.id == id) {
                            *existing = api.clone();
                        } else {
                            prefs.apis.push(api.clone());
                        }
                        crate::model::maccms::set_prefs(prefs);
                        // 接口地址可能已变化：清空当前接口缓存列表，重新按需加载。
                        if self.library.maccms.api_id.as_deref() == Some(id.as_str()) {
                            self.library.maccms.select_api(id.clone());
                        }
                        if let Some(dialog) = self.maccms_dialog.as_mut() {
                            dialog.editing_id = Some(id);
                            dialog.name = api.name;
                            dialog.url = api.url;
                            dialog.message = Some(JellyfinFormMessage::success("接口已保存"));
                        }
                    }
                    Err(err) => {
                        if let Some(dialog) = self.maccms_dialog.as_mut() {
                            dialog.message = Some(JellyfinFormMessage::error(err));
                        }
                    }
                }
            }
        }
    }
}
