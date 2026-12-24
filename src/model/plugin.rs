//! 片库来源插件：内置「本地片库 / Jellyfin / Emby / Bilibili / 抖音 / SMB 局域网共享 / 抖音精选 / 红果短剧 / 苹果 CMS」九个来源。
//!
//! P1 先落地来源注册表、启用状态、来源切换与演示条目（不发起任何网络请求）；
//! 后续 P3–P6 在同一个 [`SourceId`] 与来源抽象上接入真实登录、片库拉取与播放。

use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use super::film::{Chapter, Film};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceId {
    Local,
    Jellyfin,
    Emby,
    Bilibili,
    Douyin,
    Smb,
    DouyinJingxuan,
    Hongguo,
    AppleCms,
}

impl SourceId {
    pub const ALL: [Self; 9] = [
        Self::Local,
        Self::Jellyfin,
        Self::Emby,
        Self::Bilibili,
        Self::Douyin,
        Self::Smb,
        Self::DouyinJingxuan,
        Self::Hongguo,
        Self::AppleCms,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Local => 0,
            Self::Jellyfin => 1,
            Self::Emby => 2,
            Self::Bilibili => 3,
            Self::Douyin => 4,
            Self::Smb => 5,
            Self::DouyinJingxuan => 6,
            Self::Hongguo => 7,
            Self::AppleCms => 8,
        }
    }

    /// 在线媒体服务器来源对应的协议类型（本地 / Bilibili / 抖音返回 None）。
    pub const fn server_kind(self) -> Option<crate::media::jellyfin::ServerKind> {
        match self {
            Self::Jellyfin => Some(crate::media::jellyfin::ServerKind::Jellyfin),
            Self::Emby => Some(crate::media::jellyfin::ServerKind::Emby),
            _ => None,
        }
    }

    pub const fn is_local(self) -> bool {
        matches!(self, Self::Local)
    }

    /// 来源名称（Toast、插件面板标题与片库计数用）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Local => "本地片库",
            Self::Jellyfin => "Jellyfin",
            Self::Emby => "Emby",
            Self::Bilibili => "Bilibili",
            Self::Douyin => "抖音",
            Self::Smb => "SMB / 局域网共享",
            Self::DouyinJingxuan => "抖音精选",
            Self::Hongguo => "红果短剧",
            Self::AppleCms => "苹果 CMS",
        }
    }

    /// 左栏与顶栏徽章上的短名称。
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Local => "本地",
            Self::Jellyfin => "Jellyfin",
            Self::Emby => "Emby",
            Self::Bilibili => "Bilibili",
            Self::Douyin => "抖音",
            Self::Smb => "SMB",
            Self::DouyinJingxuan => "抖音精选",
            Self::Hongguo => "红果",
            Self::AppleCms => "苹果CMS",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Local => "扫描本机文件夹，离线可用",
            Self::Jellyfin => "连接自建 Jellyfin 媒体服务器",
            Self::Emby => "连接 Emby 媒体服务器",
            Self::Bilibili => "扫码登录，同步收藏与稍后再看",
            Self::Douyin => "粘贴网页端 Cookie，按需浏览推荐 / 搜索 / 历史 / 收藏",
            Self::Smb => "连接多个局域网 SMB 共享文件夹",
            Self::DouyinJingxuan => "浏览抖音精选中长视频，按分类刷精选内容",
            Self::Hongguo => "免登录浏览红果短剧推荐、搜索与分集播放",
            Self::AppleCms => "接入多个苹果 CMS 接口，兼容 JSON 与 XML 采集",
        }
    }

    /// 卡片右侧操作按钮文案。
    pub const fn action_label(self) -> &'static str {
        match self {
            Self::Local => "切换",
            Self::Jellyfin | Self::Emby => "配置连接",
            Self::Bilibili => "扫码登录",
            Self::Douyin => "填写 Cookie",
            Self::Smb => "管理共享",
            Self::DouyinJingxuan => "填写 Cookie",
            Self::Hongguo => "免登录浏览",
            Self::AppleCms => "管理接口",
        }
    }

    /// 片名上方标记行的前缀（等宽字体）。
    pub const fn kicker(self) -> &'static str {
        match self {
            Self::Local => "本地典藏",
            Self::Jellyfin => "JELLYFIN 片库",
            Self::Emby => "EMBY 片库",
            Self::Bilibili => "BILIBILI 片库",
            Self::Douyin => "抖音 片库",
            Self::Smb => "SMB 片库",
            Self::DouyinJingxuan => "抖音精选",
            Self::Hongguo => "红果短剧",
            Self::AppleCms => "苹果 CMS",
        }
    }

    /// 片库计数后缀（如 `2 / 3 · Jellyfin 片库`）。
    pub const fn library_label(self) -> &'static str {
        match self {
            Self::Local => "本机片库",
            Self::Jellyfin => "Jellyfin 片库",
            Self::Emby => "Emby 片库",
            Self::Bilibili => "Bilibili 片库",
            Self::Douyin => "抖音 片库",
            Self::Smb => "SMB 片库",
            Self::DouyinJingxuan => "抖音精选",
            Self::Hongguo => "红果短剧",
            Self::AppleCms => "苹果 CMS",
        }
    }

    /// 接入阶段说明（P1 阶段仅展开说明，不发起连接）。
    pub const fn stage(self) -> &'static str {
        match self {
            Self::Local => "内置",
            Self::Jellyfin => "P3",
            Self::Emby => "P4",
            Self::Bilibili => "P5",
            Self::Douyin => "P8",
            Self::Smb => "内置",
            Self::DouyinJingxuan => "内置",
            Self::Hongguo => "内置",
            Self::AppleCms => "内置",
        }
    }

    /// 插件面板底部展示的接入说明。
    pub const fn setup_hint(self) -> &'static str {
        match self {
            Self::Local => "点击「设置目录」添加多个本地视频文件夹；保存后合并扫描为一个片库，离线可用。",
            Self::Jellyfin => "填写服务器地址与账号（或 API Key），测试连接后同步电影库并直连播放；凭据仅保存在本机用户目录。",
            Self::Emby => "填写服务器地址与账号（或 API Key），测试连接后同步电影库并直连播放；凭据仅保存在本机用户目录。",
            Self::Bilibili => {
                "点击「扫码登录」打开登录对话框，用哔哩哔哩客户端扫码；登录后同步稍后再看与收藏夹，Cookie 仅保存在本机用户目录。"
            }
            Self::Douyin => {
                "点击「填写 Cookie」粘贴抖音网页端（douyin.com）已登录的完整 Cookie 请求头；登录后可按需浏览推荐、搜索、历史与收藏并播放，Cookie 仅保存在本机用户目录。"
            }
            Self::Smb => {
                "点击「管理共享」添加多个局域网 SMB 设备或共享文件夹（主机、共享名、可选子目录与账号）；macOS / Windows 自动挂载并扫描，密码仅保存在本机用户目录。"
            }
            Self::DouyinJingxuan => {
                "浏览抖音精选 App 的中长视频推荐，支持全部 / 公开课 / 知识 / 影视 / 音乐等分类；复用抖音插件的网页端 Cookie 登录态，无需单独登录。"
            }
            Self::Hongguo => {
                "无需登录即可浏览红果短剧推荐频道、搜索短剧，并读取完整分集目录在线播放；剧集列表与封面按需加载。"
            }
            Self::AppleCms => {
                "点击「管理接口」添加多个苹果 CMS API 地址（如 https://host/api.php/provide/vod/）；自动识别 JSON 与 XML 返回，支持分页浏览、搜索、分集播放与封面缓存。"
            }
        }
    }
}

/// 插件启停与当前来源（全局单例；`film::library()` 据此返回对应来源的片库）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginConfig {
    /// 顺序与 [`SourceId::ALL`] 一致；本地片库始终启用。
    pub enabled: [bool; 9],
    pub active: SourceId,
}

impl Default for PluginConfig {
    fn default() -> Self {
        Self {
            // 内置在线插件默认启用（状态为「待配置 / 未登录」），演示片库可直接切换预览。
            enabled: [true; 9],
            active: SourceId::Local,
        }
    }
}

static REGISTRY: RwLock<PluginConfig> = RwLock::new(PluginConfig {
    enabled: [true; 9],
    active: SourceId::Local,
});

pub fn config() -> PluginConfig {
    REGISTRY.read().map(|g| *g).unwrap_or_default()
}

pub fn active() -> SourceId {
    config().active
}

pub fn is_enabled(source: SourceId) -> bool {
    source.is_local() || config().enabled[source.index()]
}

/// 设为当前片库来源；停用的在线插件会被拒绝。返回是否切换成功。
pub fn set_active(source: SourceId) -> bool {
    if !is_enabled(source) {
        return false;
    }
    if let Ok(mut guard) = REGISTRY.write() {
        guard.active = source;
    }
    true
}

/// 切换插件启停状态，返回新状态（本地片库不可停用）。停用当前来源时自动切回本地片库。
pub fn toggle(source: SourceId) -> bool {
    if source.is_local() {
        return true;
    }
    if let Ok(mut guard) = REGISTRY.write() {
        let slot = &mut guard.enabled[source.index()];
        *slot = !*slot;
        let now = *slot;
        if !now && guard.active == source {
            guard.active = SourceId::Local;
        }
        return now;
    }
    true
}

/// 从持久化配置恢复启停与当前来源：本地始终启用；当前来源被停用时回退本地。
pub fn restore(active: SourceId, enabled: [bool; 9]) {
    let mut next = enabled;
    next[SourceId::Local.index()] = true;
    let active = if next[active.index()] {
        active
    } else {
        SourceId::Local
    };
    if let Ok(mut guard) = REGISTRY.write() {
        *guard = PluginConfig {
            enabled: next,
            active,
        };
    }
}

/// 恢复默认：全部在线插件启用、当前来源回到本地片库（扫描/测试清理时使用）。
pub fn reset() {
    if let Ok(mut guard) = REGISTRY.write() {
        *guard = PluginConfig::default();
    }
}

/// 媒体服务器（Jellyfin / Emby）完整状态行文案。
fn describe_server_status(status: super::jellyfin::JellyfinStatus) -> String {
    match status {
        super::jellyfin::JellyfinStatus::Connected {
            server,
            username,
            count,
        } => {
            if count > 0 {
                if username.trim().is_empty() || username == "API Key" {
                    format!("已连接 · {server} · {count} 部影片")
                } else {
                    format!("已连接 · {server} · {count} 部影片 · {username}")
                }
            } else {
                format!("已连接 · {server} · 尚未同步片库")
            }
        }
        super::jellyfin::JellyfinStatus::NeedsAuth { server } => {
            format!("已启用 · {server} · 登录已过期")
        }
        super::jellyfin::JellyfinStatus::Unconfigured => "已启用 · 未配置连接".to_owned(),
    }
}

/// 左栏与卡片状态行短文案。
pub fn status_short(source: SourceId) -> &'static str {
    if !is_enabled(source) {
        return "已停用";
    }
    match source {
        SourceId::Local => "已启用",
        SourceId::Jellyfin => match super::jellyfin::status() {
            super::jellyfin::JellyfinStatus::Connected { .. } => "已连接",
            super::jellyfin::JellyfinStatus::NeedsAuth { .. } => "需登录",
            super::jellyfin::JellyfinStatus::Unconfigured => "待配置",
        },
        SourceId::Emby => {
            match super::jellyfin::status_for(crate::media::jellyfin::ServerKind::Emby) {
                super::jellyfin::JellyfinStatus::Connected { .. } => "已连接",
                super::jellyfin::JellyfinStatus::NeedsAuth { .. } => "需登录",
                super::jellyfin::JellyfinStatus::Unconfigured => "待配置",
            }
        }
        SourceId::Bilibili => match super::bilibili::status() {
            super::bilibili::BilibiliStatus::LoggedIn { .. } => "已登录",
            super::bilibili::BilibiliStatus::Expired { .. } => "需登录",
            super::bilibili::BilibiliStatus::Unconfigured => "未登录",
        },
        SourceId::Douyin | SourceId::DouyinJingxuan => match super::douyin::status() {
            super::douyin::DouyinStatus::LoggedIn { .. } => "已登录",
            super::douyin::DouyinStatus::Expired { .. } => "需登录",
            super::douyin::DouyinStatus::Unconfigured => "未登录",
        },
        SourceId::Hongguo => "免登录",
        SourceId::AppleCms => {
            if super::maccms::prefs().is_empty() {
                "待配置"
            } else {
                "已就绪"
            }
        }
        SourceId::Smb => match super::smb::status() {
            super::smb::SmbStatus::Unconfigured => "待配置",
            super::smb::SmbStatus::Configured => "待扫描",
            super::smb::SmbStatus::Scanning => "连接中",
            super::smb::SmbStatus::Ready { failed: 0, .. } => "已连接",
            super::smb::SmbStatus::Ready { .. } => "部分可用",
            super::smb::SmbStatus::Failed { .. } => "需检查",
        },
    }
}

/// 插件面板里的完整状态行（说明当前是演示条目还是真实扫描）。
pub fn status_detail(source: SourceId) -> String {
    if !is_enabled(source) {
        return "已停用 · 可在需要时启用".to_owned();
    }
    match source {
        SourceId::Local => {
            if super::film::active_source() == SourceId::Local && super::film::using_real_library()
            {
                format!("已启用 · 已扫描 {} 部", super::film::library().len())
            } else {
                "已启用 · 演示片库".to_owned()
            }
        }
        SourceId::Jellyfin => describe_server_status(super::jellyfin::status()),
        SourceId::Emby => describe_server_status(super::jellyfin::status_for(
            crate::media::jellyfin::ServerKind::Emby,
        )),
        SourceId::Bilibili => match super::bilibili::status() {
            super::bilibili::BilibiliStatus::LoggedIn { uname, count, .. } => {
                if count > 0 {
                    format!("已登录 · {uname} · {count} 部视频")
                } else {
                    format!("已登录 · {uname} · 尚未同步片库")
                }
            }
            super::bilibili::BilibiliStatus::Expired { .. } => "已启用 · 登录已过期".to_owned(),
            super::bilibili::BilibiliStatus::Unconfigured => "已启用 · 未登录".to_owned(),
        },
        SourceId::Douyin | SourceId::DouyinJingxuan => match super::douyin::status() {
            super::douyin::DouyinStatus::LoggedIn { nickname, .. } => {
                format!("已登录 · {nickname} · 按需加载")
            }
            super::douyin::DouyinStatus::Expired { .. } => "已启用 · 登录已过期".to_owned(),
            super::douyin::DouyinStatus::Unconfigured => "已启用 · 未登录".to_owned(),
        },
        SourceId::Hongguo => "已启用 · 免登录 · 按需加载".to_owned(),
        SourceId::AppleCms => {
            let count = super::maccms::prefs().apis.len();
            if count == 0 {
                "已启用 · 未添加接口".to_owned()
            } else {
                format!("已启用 · {count} 个接口 · 按需加载")
            }
        }
        SourceId::Smb => {
            let shares = super::smb::prefs().shares.len();
            match super::smb::status() {
                super::smb::SmbStatus::Unconfigured => "已启用 · 未添加共享".to_owned(),
                super::smb::SmbStatus::Configured => {
                    format!("已启用 · {shares} 个共享 · 待扫描")
                }
                super::smb::SmbStatus::Scanning => {
                    format!("已启用 · 正在连接 {shares} 个共享…")
                }
                super::smb::SmbStatus::Ready {
                    shares,
                    films,
                    failed,
                } => {
                    if failed > 0 {
                        format!("已连接 · {shares} 个共享 · {films} 部影片 · {failed} 个失败")
                    } else {
                        format!("已连接 · {shares} 个共享 · {films} 部影片")
                    }
                }
                super::smb::SmbStatus::Failed { message } => {
                    format!("已启用 · {message}")
                }
            }
        }
    }
}

// ── P1 演示条目（不联网，仅用于验证来源切换后的片库 / 队列 / 信息页联动） ──

const MAIN_CHAPTER: &[Chapter] = &[Chapter {
    name: "正片",
    at: 0,
}];

const JELLYFIN_FILMS: [Film; 3] = [
    Film {
        id: "jf-tidal-station",
        cn: "潮汐观测站",
        en: "TIDAL STATION",
        img: "hero.jpg",
        alt: "《潮汐观测站》演示画面：夜色中的海岸观测站",
        year: 2024,
        director: "陈屿",
        genre: "科幻 / 剧情",
        duration: 7240,
        progress: 1820,
        res: "4K HDR",
        spec: "HEVC 10-bit · 3840×2160 · 24.000 fps",
        audio: "DTS 5.1",
        size: "—",
        rating: "8.3 / 10",
        file: "TidalStation.2024.2160p.mkv",
        path: "https://jellyfin.local/Items/jf-tidal-station/Play",
        sub: "远程片库 · Jellyfin",
        want: false,
        chapters: MAIN_CHAPTER,
    },
    Film {
        id: "jf-silent-frequency",
        cn: "静默频率",
        en: "SILENT FREQUENCY",
        img: "night-flight.jpg",
        alt: "《静默频率》演示画面：夜间驾驶舱与无线电波",
        year: 2021,
        director: "沈一舟",
        genre: "悬疑 / 剧情",
        duration: 5980,
        progress: 0,
        res: "1080P",
        spec: "H.264 8-bit · 1920×1080 · 24.000 fps",
        audio: "AAC 5.1",
        size: "—",
        rating: "7.9 / 10",
        file: "SilentFrequency.2021.1080p.mkv",
        path: "https://jellyfin.local/Items/jf-silent-frequency/Play",
        sub: "远程片库 · Jellyfin",
        want: false,
        chapters: MAIN_CHAPTER,
    },
    Film {
        id: "jf-north-shore",
        cn: "北岸档案",
        en: "NORTH SHORE FILES",
        img: "salt-lake.jpg",
        alt: "《北岸档案》演示画面：盐湖与远山",
        year: 2018,
        director: "顾青",
        genre: "纪录",
        duration: 4320,
        progress: 900,
        res: "4K",
        spec: "H.264 8-bit · 3840×2160 · 25.000 fps",
        audio: "AAC 2.0",
        size: "—",
        rating: "8.0 / 10",
        file: "NorthShoreFiles.2018.2160p.mkv",
        path: "https://jellyfin.local/Items/jf-north-shore/Play",
        sub: "远程片库 · Jellyfin",
        want: false,
        chapters: MAIN_CHAPTER,
    },
];

const EMBY_FILMS: [Film; 2] = [
    Film {
        id: "emby-night-train",
        cn: "夜行列车",
        en: "NIGHT TRAIN",
        img: "old-platform.jpg",
        alt: "《夜行列车》演示画面：夜间站台与列车灯光",
        year: 2022,
        director: "许闻",
        genre: "剧情 / 公路",
        duration: 6840,
        progress: 1400,
        res: "1080P",
        spec: "H.264 8-bit · 1920×1080 · 24.000 fps",
        audio: "DTS 5.1",
        size: "—",
        rating: "8.2 / 10",
        file: "NightTrain.2022.1080p.mkv",
        path: "https://emby.local/Items/emby-night-train/Play",
        sub: "远程片库 · Emby",
        want: false,
        chapters: MAIN_CHAPTER,
    },
    Film {
        id: "emby-glasshouse",
        cn: "玻璃温室",
        en: "GLASSHOUSE",
        img: "forest-signal.jpg",
        alt: "《玻璃温室》演示画面：林间信号塔与薄雾",
        year: 2020,
        director: "闻溪",
        genre: "文艺 / 剧情",
        duration: 5120,
        progress: 0,
        res: "4K",
        spec: "HEVC 10-bit · 3840×2160 · 23.976 fps",
        audio: "AAC 5.1",
        size: "—",
        rating: "7.8 / 10",
        file: "Glasshouse.2020.2160p.mkv",
        path: "https://emby.local/Items/emby-glasshouse/Play",
        sub: "远程片库 · Emby",
        want: false,
        chapters: MAIN_CHAPTER,
    },
];

const BILIBILI_FILMS: [Film; 2] = [
    Film {
        id: "bili-kitchen-physics",
        cn: "厨房里的物理课",
        en: "KITCHEN PHYSICS",
        img: "windshear.jpg",
        alt: "《厨房里的物理课》演示封面：旷野中的风与光",
        year: 2025,
        director: "UP 主 · 老周",
        genre: "知识 / 科普",
        duration: 1260,
        progress: 320,
        res: "1080P",
        spec: "H.264 8-bit · 1920×1080 · 30.000 fps",
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: "BV1KitchenPhysics",
        path: "https://www.bilibili.com/video/BV1KitchenPhysics",
        sub: "演示条目 · 扫码登录后同步",
        want: false,
        chapters: MAIN_CHAPTER,
    },
    Film {
        id: "bili-city-cycling",
        cn: "城市骑行日记",
        en: "CITY CYCLING",
        img: "snowline.jpg",
        alt: "《城市骑行日记》演示封面：雪线公路",
        year: 2026,
        director: "UP 主 · 阿澈",
        genre: "生活 / 纪录",
        duration: 845,
        progress: 0,
        res: "1080P",
        spec: "HEVC 8-bit · 1920×1080 · 30.000 fps",
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: "BV1CityCycling",
        path: "https://www.bilibili.com/video/BV1CityCycling",
        sub: "演示条目 · 扫码登录后同步",
        want: false,
        chapters: MAIN_CHAPTER,
    },
];

const DOUYIN_FILMS: [Film; 2] = [
    Film {
        id: "douyin-demo-tech",
        cn: "一分钟看懂芯片制造",
        en: "DOUYIN DEMO",
        img: "placeholder.jpg",
        alt: "《一分钟看懂芯片制造》演示封面",
        year: 2026,
        director: "抖音作者 · 演示",
        genre: "知识 / 科技",
        duration: 185,
        progress: 0,
        res: "1080P",
        spec: "抖音 Web · MP4 直链",
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: "douyin-demo-tech.mp4",
        path: "https://www.douyin.com/video/demo",
        sub: "演示条目 · 登录后动态加载",
        want: false,
        chapters: MAIN_CHAPTER,
    },
    Film {
        id: "douyin-demo-food",
        cn: "街头小馆的一碗面",
        en: "DOUYIN DEMO 2",
        img: "placeholder.jpg",
        alt: "《街头小馆的一碗面》演示封面",
        year: 2026,
        director: "抖音作者 · 演示",
        genre: "美食 / 生活",
        duration: 96,
        progress: 0,
        res: "1080P",
        spec: "抖音 Web · MP4 直链",
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: "douyin-demo-food.mp4",
        path: "https://www.douyin.com/video/demo2",
        sub: "演示条目 · 登录后动态加载",
        want: false,
        chapters: MAIN_CHAPTER,
    },
];

const DOUYIN_JINGXUAN_FILMS: [Film; 2] = [
    Film {
        id: "douyin-jingxuan-demo-knowledge",
        cn: "为什么火箭要斜着发射",
        en: "",
        img: "placeholder.jpg",
        alt: "《为什么火箭要斜着发射》演示封面",
        year: 2026,
        director: "抖音精选作者 · 演示",
        genre: "知识",
        duration: 1260,
        progress: 0,
        res: "1080P",
        spec: "抖音精选 · MP4 直链",
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: "douyin-jingxuan-demo-1.mp4",
        path: "https://www.douyin.com/video/demo-jx-1",
        sub: "演示条目 · 打开后动态加载精选",
        want: false,
        chapters: MAIN_CHAPTER,
    },
    Film {
        id: "douyin-jingxuan-demo-film",
        cn: "深海纪录片 · 蓝鲸之歌",
        en: "",
        img: "placeholder.jpg",
        alt: "《深海纪录片 · 蓝鲸之歌》演示封面",
        year: 2026,
        director: "抖音精选作者 · 演示",
        genre: "影视",
        duration: 1800,
        progress: 0,
        res: "1080P",
        spec: "抖音精选 · MP4 直链",
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: "douyin-jingxuan-demo-2.mp4",
        path: "https://www.douyin.com/video/demo-jx-2",
        sub: "演示条目 · 打开后动态加载精选",
        want: false,
        chapters: MAIN_CHAPTER,
    },
];

const SMB_FILMS: [Film; 2] = [
    Film {
        id: "smb-demo-nas",
        cn: "客厅 NAS · 示例影片",
        en: "SMB DEMO",
        img: "placeholder.jpg",
        alt: "《客厅 NAS · 示例影片》演示封面",
        year: 2026,
        director: "SMB 共享 · 演示",
        genre: "SMB · 局域网共享",
        duration: 5400,
        progress: 0,
        res: "4K",
        spec: "SMB 共享 · 自动挂载后由 FFmpeg 解码",
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: "demo.mkv",
        path: "smb://nas.local/video/demo.mkv",
        sub: "演示条目 · 添加共享后扫描",
        want: false,
        chapters: MAIN_CHAPTER,
    },
    Film {
        id: "smb-demo-room",
        cn: "书房共享 · 示例影片",
        en: "SMB DEMO 2",
        img: "placeholder.jpg",
        alt: "《书房共享 · 示例影片》演示封面",
        year: 2026,
        director: "SMB 共享 · 演示",
        genre: "SMB · 局域网共享",
        duration: 3120,
        progress: 0,
        res: "1080P",
        spec: "SMB 共享 · 自动挂载后由 FFmpeg 解码",
        audio: "AAC 2.0",
        size: "—",
        rating: "—",
        file: "demo2.mp4",
        path: "smb://nas.local/movies/demo2.mp4",
        sub: "演示条目 · 添加共享后扫描",
        want: false,
        chapters: MAIN_CHAPTER,
    },
];

/// 在线来源的 P1 演示片库；本地来源返回 None（走 `film::library()` 的本地数据）。
pub fn mock_films(source: SourceId) -> Option<&'static [Film]> {
    match source {
        SourceId::Local => None,
        SourceId::Jellyfin => Some(&JELLYFIN_FILMS),
        SourceId::Emby => Some(&EMBY_FILMS),
        SourceId::Bilibili => Some(&BILIBILI_FILMS),
        SourceId::Douyin => Some(&DOUYIN_FILMS),
        SourceId::Smb => Some(&SMB_FILMS),
        SourceId::DouyinJingxuan => Some(&DOUYIN_JINGXUAN_FILMS),
        SourceId::Hongguo => None,
        SourceId::AppleCms => None,
    }
}
