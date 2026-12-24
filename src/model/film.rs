//! 片库数据：默认是 8 部虚构演示影片；M2 起可由真实文件夹扫描结果替换运行期片库。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;

use super::plugin::{self, SourceId};

#[derive(Clone, Copy, Debug)]
pub struct Chapter {
    pub name: &'static str,
    pub at: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Film {
    pub id: &'static str,
    pub cn: &'static str,
    pub en: &'static str,
    pub img: &'static str,
    pub alt: &'static str,
    pub year: u16,
    pub director: &'static str,
    pub genre: &'static str,
    pub duration: u32,
    pub progress: u32,
    pub res: &'static str,
    pub spec: &'static str,
    pub audio: &'static str,
    pub size: &'static str,
    pub rating: &'static str,
    pub file: &'static str,
    pub path: &'static str,
    pub sub: &'static str,
    pub want: bool,
    pub chapters: &'static [Chapter],
}

/// 在线按需片库（如红果短剧）尚未加载任何内容时的占位影片，避免主界面展示演示片库内容。
pub const EMPTY_FILM: Film = Film {
    id: "",
    cn: "片库还没有内容",
    en: "LIBRARY IS EMPTY",
    img: "hero.jpg",
    alt: "片库暂无内容",
    year: 2026,
    director: "",
    genre: "",
    duration: 0,
    progress: 0,
    res: "",
    spec: "",
    audio: "AAC 2.0",
    size: "—",
    rating: "—",
    file: "",
    path: "",
    sub: "打开片库，浏览推荐短剧或搜索想看的内容",
    want: false,
    chapters: &[],
};

/// 本地片库已配置目录但尚未扫描完成时的占位影片，避免展示内置演示影片。
pub const LOCAL_EMPTY_FILM: Film = Film {
    id: "local-empty",
    cn: "本地片库暂无视频",
    en: "LOCAL LIBRARY",
    img: "hero.jpg",
    alt: "本地片库暂无内容",
    year: 2026,
    director: "",
    genre: "",
    duration: 0,
    progress: 0,
    res: "",
    spec: "",
    audio: "AAC 2.0",
    size: "—",
    rating: "—",
    file: "",
    path: "",
    sub: "打开片库实时扫描本地目录，或在片库来源中设置目录",
    want: false,
    chapters: &[],
};

/// SMB 片库只列出了文件夹、尚未打开任何含视频的目录时的占位影片。
pub const SMB_EMPTY_FILM: Film = Film {
    id: "smb-empty",
    cn: "局域网共享",
    en: "SMB LAN",
    img: "hero.jpg",
    alt: "局域网共享目录",
    year: 2026,
    director: "",
    genre: "",
    duration: 0,
    progress: 0,
    res: "",
    spec: "",
    audio: "AAC 2.0",
    size: "—",
    rating: "—",
    file: "",
    path: "",
    sub: "打开片库按需浏览共享文件夹",
    want: false,
    chapters: &[],
};

pub const FILMS: [Film; 8] = [
    Film {
        id: "mist-harbor",
        cn: "雾港",
        en: "MIST HARBOR",
        img: "hero.jpg",
        alt: "《雾港》电影画面：蓝调时刻的湿漉漉码头与远处灯塔",
        year: 2023,
        director: "林知远",
        genre: "剧情 / 悬疑",
        duration: 6428,
        progress: 2294,
        res: "4K HDR",
        spec: "HEVC 10-bit · 3840×2160 · 23.976 fps",
        audio: "DTS-HD MA 5.1",
        size: "18.4 GB",
        rating: "8.6 / 10",
        file: "MistHarbor.2023.2160p.HDR.mkv",
        path: "/Volumes/Film/MistHarbor.2023.2160p.HDR.mkv",
        sub: "别回头，灯还亮着。",
        want: false,
        chapters: &[
            Chapter {
                name: "潮痕",
                at: 0,
            },
            Chapter {
                name: "雾中灯塔",
                at: 1120,
            },
            Chapter {
                name: "守夜人",
                at: 2292,
            },
            Chapter {
                name: "退潮",
                at: 3740,
            },
            Chapter {
                name: "最后的船",
                at: 5325,
            },
        ],
    },
    Film {
        id: "night-flight",
        cn: "夜航",
        en: "NIGHT FLIGHT",
        img: "night-flight.jpg",
        alt: "《夜航》电影画面：午夜客机驾驶舱与跑道光点",
        year: 2019,
        director: "周牧",
        genre: "惊悚 / 悬疑",
        duration: 7605,
        progress: 2530,
        res: "1080P",
        spec: "H.264 8-bit · 1920×1080 · 24.000 fps",
        audio: "AAC 2.0",
        size: "7.2 GB",
        rating: "8.1 / 10",
        file: "NightFlight.2019.1080p.mkv",
        path: "/Volumes/Film/NightFlight.2019.1080p.mkv",
        sub: "跑道尽头，城市正在醒来。",
        want: false,
        chapters: &[
            Chapter {
                name: "起飞",
                at: 0,
            },
            Chapter {
                name: "云层之上",
                at: 1450,
            },
            Chapter {
                name: "自动驾驶",
                at: 3090,
            },
            Chapter {
                name: "盲降",
                at: 5520,
            },
            Chapter {
                name: "落地",
                at: 7080,
            },
        ],
    },
    Film {
        id: "salt-lake",
        cn: "盐湖",
        en: "SALT FLAT",
        img: "salt-lake.jpg",
        alt: "《盐湖》电影画面：天空之镜与一辆老式越野车",
        year: 2021,
        director: "沈遥",
        genre: "剧情 / 公路",
        duration: 4930,
        progress: 1122,
        res: "4K",
        spec: "HEVC 10-bit · 3840×2160 · 25.000 fps",
        audio: "DTS 5.1",
        size: "12.6 GB",
        rating: "8.3 / 10",
        file: "SaltFlat.2021.2160p.mkv",
        path: "/Volumes/Film/SaltFlat.2021.2160p.mkv",
        sub: "水面之下，没有方向。",
        want: true,
        chapters: &[
            Chapter {
                name: "倒影",
                at: 0,
            },
            Chapter {
                name: "盐壳",
                at: 965,
            },
            Chapter {
                name: "正午",
                at: 2060,
            },
            Chapter {
                name: "海市",
                at: 3520,
            },
            Chapter {
                name: "日落",
                at: 4320,
            },
        ],
    },
    Film {
        id: "windshear",
        cn: "风切变",
        en: "WINDSHEAR",
        img: "windshear.jpg",
        alt: "《风切变》电影画面：暴风云下的高山气象站",
        year: 2020,
        director: "顾北",
        genre: "纪录 / 自然",
        duration: 3510,
        progress: 0,
        res: "HDR",
        spec: "HEVC 10-bit · 3840×2160 · 23.976 fps",
        audio: "DTS-HD MA 5.1",
        size: "9.8 GB",
        rating: "7.9 / 10",
        file: "Windshear.2020.HDR.mkv",
        path: "/Volumes/Film/Windshear.2020.HDR.mkv",
        sub: "气压还在下降。",
        want: false,
        chapters: &[
            Chapter {
                name: "气压下降",
                at: 0,
            },
            Chapter {
                name: "风眼",
                at: 1240,
            },
            Chapter {
                name: "切变",
                at: 2210,
            },
            Chapter {
                name: "信号中断",
                at: 3000,
            },
        ],
    },
    Film {
        id: "old-platform",
        cn: "旧站台",
        en: "OLD PLATFORM",
        img: "old-platform.jpg",
        alt: "《旧站台》电影画面：雨后深夜的乡村小火车站",
        year: 2017,
        director: "许青",
        genre: "剧情 / 文艺",
        duration: 5708,
        progress: 3735,
        res: "1080P",
        spec: "H.264 8-bit · 1920×1080 · 24.000 fps",
        audio: "AAC 2.0",
        size: "6.4 GB",
        rating: "8.0 / 10",
        file: "OldPlatform.2017.1080p.mkv",
        path: "/Volumes/Film/OldPlatform.2017.1080p.mkv",
        sub: "末班车从不迟到。",
        want: false,
        chapters: &[
            Chapter {
                name: "末班",
                at: 0,
            },
            Chapter {
                name: "长椅",
                at: 1580,
            },
            Chapter {
                name: "雨停",
                at: 3120,
            },
            Chapter {
                name: "远方信号",
                at: 4550,
            },
        ],
    },
    Film {
        id: "forest-signal",
        cn: "林间电波",
        en: "FOREST SIGNAL",
        img: "forest-signal.jpg",
        alt: "《林间电波》电影画面：浓雾森林中的无线电中继塔",
        year: 2022,
        director: "梁夜",
        genre: "科幻 / 悬疑",
        duration: 2880,
        progress: 1268,
        res: "4K",
        spec: "HEVC 10-bit · 3840×2160 · 25.000 fps",
        audio: "DTS 5.1",
        size: "8.1 GB",
        rating: "7.8 / 10",
        file: "ForestSignal.2022.2160p.mkv",
        path: "/Volumes/Film/ForestSignal.2022.2160p.mkv",
        sub: "频率 88.6，有人回应。",
        want: true,
        chapters: &[
            Chapter {
                name: "频率",
                at: 0,
            },
            Chapter {
                name: "塔下",
                at: 860,
            },
            Chapter {
                name: "呼叫",
                at: 1840,
            },
            Chapter {
                name: "回应",
                at: 2520,
            },
        ],
    },
    Film {
        id: "snowline",
        cn: "雪线以上",
        en: "ABOVE THE SNOWLINE",
        img: "snowline.jpg",
        alt: "《雪线以上》电影画面：黎明前的雪山山脊与登山者剪影",
        year: 2018,
        director: "程野",
        genre: "冒险 / 纪录",
        duration: 4466,
        progress: 760,
        res: "4K",
        spec: "HEVC 10-bit · 3840×2160 · 23.976 fps",
        audio: "DTS-HD MA 5.1",
        size: "11.2 GB",
        rating: "8.2 / 10",
        file: "AboveSnowline.2018.2160p.mkv",
        path: "/Volumes/Film/AboveSnowline.2018.2160p.mkv",
        sub: "再往上，只剩风的声音。",
        want: true,
        chapters: &[
            Chapter {
                name: "雪线",
                at: 0,
            },
            Chapter {
                name: "风口",
                at: 1320,
            },
            Chapter {
                name: "山脊",
                at: 2690,
            },
            Chapter {
                name: "下撤",
                at: 4020,
            },
        ],
    },
    Film {
        id: "last-screening",
        cn: "末场电影",
        en: "THE LAST SCREENING",
        img: "last-screening.jpg",
        alt: "《末场电影》电影画面：午夜老式电影院的放映光束与空座椅",
        year: 2016,
        director: "林知远",
        genre: "剧情 / 悬疑",
        duration: 5512,
        progress: 470,
        res: "4K",
        spec: "AV1 10-bit · 3840×2160 · 24.000 fps",
        audio: "Opus 5.1",
        size: "13.7 GB",
        rating: "8.7 / 10",
        file: "TheLastScreening.2016.2160p.mkv",
        path: "/Volumes/Film/TheLastScreening.2016.2160p.mkv",
        sub: "灯还亮着，电影就没有结束。",
        want: false,
        chapters: &[
            Chapter {
                name: "开场前",
                at: 0,
            },
            Chapter {
                name: "放映机",
                at: 940,
            },
            Chapter {
                name: "最后一排",
                at: 1950,
            },
            Chapter {
                name: "散场",
                at: 3020,
            },
        ],
    },
];

/// 空章节占位（在线按需片库尚未加载内容时使用）。
pub const EMPTY_CHAPTER: Chapter = Chapter { name: "", at: 0 };

/// 当前播放进度命中第几章（返回 0 基下标与章节引用）。
pub fn chapter_at(film: &Film, at: u32) -> (usize, &'static Chapter) {
    if film.chapters.is_empty() {
        return (0, &EMPTY_CHAPTER);
    }
    let mut index = 0;
    for (i, chapter) in film.chapters.iter().enumerate() {
        if at >= chapter.at {
            index = i;
        } else {
            break;
        }
    }
    (index, &film.chapters[index])
}

/// 把秒格式化为 mm:ss，超过 1 小时为 h:mm:ss。
pub fn format_time(secs: u32) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// 等宽时间码 HH:MM:SS（片长与详情用）。
pub fn format_clock(secs: u32) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// 列表中的紧凑时长：h:mm:ss（小时不补零，如 0:58:30 / 1:47:08）。
pub fn format_duration(secs: u32) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h}:{m:02}:{s:02}")
}

// ── 运行期片库（默认为内置演示数据，扫描真实文件夹后整体替换） ─────────────

static RUNTIME_LIBRARY: RwLock<Option<&'static [Film]>> = RwLock::new(None);
/// Jellyfin 真实片库（P3）：与本地片库分开保存，切换来源时互不覆盖。
static JELLYFIN_RUNTIME: RwLock<Option<&'static [Film]>> = RwLock::new(None);
/// Emby 真实片库（P4）：与 Jellyfin 分开保存，切换来源时互不覆盖。
static EMBY_RUNTIME: RwLock<Option<&'static [Film]>> = RwLock::new(None);
/// Bilibili 个人片库（P5）：登录并同步后安装，未登录时回退演示条目。
static BILIBILI_RUNTIME: RwLock<Option<&'static [Film]>> = RwLock::new(None);
/// 抖音浏览/播放过的影片（P8）：从动态浏览结果按需追加，未浏览时回退演示条目。
static DOUYIN_RUNTIME: RwLock<Option<&'static [Film]>> = RwLock::new(None);
/// 抖音精选浏览/播放过的影片：与普通抖音片库分开保存，切换来源互不覆盖。
static DOUYIN_JINGXUAN_RUNTIME: RwLock<Option<&'static [Film]>> = RwLock::new(None);
/// 红果短剧浏览/播放过的影片：按需追加。
static HONGGUO_RUNTIME: RwLock<Option<&'static [Film]>> = RwLock::new(None);
/// SMB 局域网共享聚合片库：多个共享扫描合并后安装，未扫描时回退演示条目。
static SMB_RUNTIME: RwLock<Option<&'static [Film]>> = RwLock::new(None);
/// 苹果 CMS 浏览/播放过的影片：按需追加。
static MACCMS_RUNTIME: RwLock<Option<&'static [Film]>> = RwLock::new(None);

/// 在线来源对应的真实片库槽位（本地来源返回 None）。
fn server_runtime(source: SourceId) -> Option<&'static RwLock<Option<&'static [Film]>>> {
    match source {
        SourceId::Jellyfin => Some(&JELLYFIN_RUNTIME),
        SourceId::Emby => Some(&EMBY_RUNTIME),
        SourceId::Bilibili => Some(&BILIBILI_RUNTIME),
        SourceId::Douyin => Some(&DOUYIN_RUNTIME),
        SourceId::Smb => Some(&SMB_RUNTIME),
        SourceId::DouyinJingxuan => Some(&DOUYIN_JINGXUAN_RUNTIME),
        SourceId::Hongguo => Some(&HONGGUO_RUNTIME),
        SourceId::AppleCms => Some(&MACCMS_RUNTIME),
        SourceId::Local => None,
    }
}
/// 当前运行期片库是否来自网络串流（区分本地文件夹扫描与远程流）。
static REMOTE_RUNTIME: AtomicBool = AtomicBool::new(false);

/// 演示片库第二音轨（导演评论）的占位标识；真实片库不会使用这个值。
pub const AUDIO_PLACEHOLDER: &str = "AAC 2.0 · 导演评论";

/// 当前片库来源（本地 / Jellyfin / Emby / Bilibili，由 `model::plugin` 注册表维护）。
pub fn active_source() -> SourceId {
    plugin::active()
}

/// 当前生效的片库：本地来源返回演示或真实扫描片库；Jellyfin / Emby 已同步时返回真实片库，
/// 否则返回对应插件的演示条目。
pub fn library() -> &'static [Film] {
    let source = active_source();
    if !source.is_local() {
        if let Some(slot) = server_runtime(source) {
            if let Ok(guard) = slot.read() {
                if let Some(films) = *guard {
                    return films;
                }
            }
        }
        if let Some(films) = plugin::mock_films(source) {
            return films;
        }
    }
    if let Ok(guard) = RUNTIME_LIBRARY.read() {
        if let Some(films) = *guard {
            return films;
        }
    }
    &FILMS
}

/// 当前是否使用真实片库（本地文件夹扫描 / 网络串流，或已同步的 Jellyfin / Emby 片库；
/// 在线插件的演示条目不算真实片库）。
pub fn using_real_library() -> bool {
    let source = active_source();
    if let Some(slot) = server_runtime(source) {
        return slot.read().map(|guard| guard.is_some()).unwrap_or(false);
    }
    source.is_local()
        && RUNTIME_LIBRARY
            .read()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
}

/// 当前真实片库是否来自网络串流（`SHUTTER_REMOTE_URL` 探测结果）。
pub fn using_remote_library() -> bool {
    using_real_library() && REMOTE_RUNTIME.load(Ordering::Relaxed)
}

/// 判断地址是否为受支持的远程媒体 URL。
pub fn path_is_remote(path: &str) -> bool {
    crate::media::source::is_remote_url(path)
}

/// 安装本地运行期片库但不切换当前来源（启动时先占位，避免展示内置演示影片）。
pub fn install_local_library(films: Vec<Film>) -> usize {
    let leaked: &'static [Film] = Box::leak(films.into_boxed_slice());
    let count = leaked.len();
    if let Ok(mut guard) = RUNTIME_LIBRARY.write() {
        *guard = Some(leaked);
    }
    REMOTE_RUNTIME.store(false, Ordering::Relaxed);
    count
}

/// 用真实扫描结果替换运行期片库并切回本地来源，返回影片数量。旧片库占用的少量内存随扫描次数增长（每次最多几 KB）。
pub fn install_library(films: Vec<Film>) -> usize {
    let count = install_local_library(films);
    plugin::set_active(SourceId::Local);
    count
}

/// 用网络串流探测结果替换运行期片库并切回本地来源（`using_remote_library()` 为真）。
pub fn install_remote_library(films: Vec<Film>) -> usize {
    let count = install_library(films);
    REMOTE_RUNTIME.store(true, Ordering::Relaxed);
    count
}

/// 为指定在线来源安装真实片库（Jellyfin / Emby），不改变当前来源。
pub fn install_source_library(source: SourceId, films: Vec<Film>) -> usize {
    if source.is_local() {
        return install_library(films);
    }
    let Some(slot) = server_runtime(source) else {
        return 0;
    };
    // 按需加载：连接时可能尚无影片，但仍需标记为真实片库，避免回退演示条目。
    let leaked: &'static [Film] = Box::leak(films.into_boxed_slice());
    let count = leaked.len();
    if let Ok(mut guard) = slot.write() {
        *guard = Some(leaked);
    }
    count
}

/// 卸载指定在线来源的真实片库（清除连接或测试清理时使用）。
pub fn uninstall_source_library(source: SourceId) {
    if let Some(slot) = server_runtime(source) {
        if let Ok(mut guard) = slot.write() {
            *guard = None;
        }
    }
}

/// 恢复内置演示片库并重置插件来源（空文件夹或测试清理时使用）。
pub fn restore_demo_library() {
    if let Ok(mut guard) = RUNTIME_LIBRARY.write() {
        *guard = None;
    }
    if let Ok(mut guard) = JELLYFIN_RUNTIME.write() {
        *guard = None;
    }
    if let Ok(mut guard) = EMBY_RUNTIME.write() {
        *guard = None;
    }
    if let Ok(mut guard) = BILIBILI_RUNTIME.write() {
        *guard = None;
    }
    if let Ok(mut guard) = DOUYIN_RUNTIME.write() {
        *guard = None;
    }
    if let Ok(mut guard) = SMB_RUNTIME.write() {
        *guard = None;
    }
    if let Ok(mut guard) = DOUYIN_JINGXUAN_RUNTIME.write() {
        *guard = None;
    }
    if let Ok(mut guard) = HONGGUO_RUNTIME.write() {
        *guard = None;
    }
    if let Ok(mut guard) = MACCMS_RUNTIME.write() {
        *guard = None;
    }
    REMOTE_RUNTIME.store(false, Ordering::Relaxed);
    plugin::reset();
    super::jellyfin::reset_runtime();
    super::bilibili::reset_runtime();
    super::smb::reset_runtime();
}

/// 把运行期字符串转为 `Film` 需要的 `'static` 引用（每次扫描数量有限）。
pub fn leak_str(value: impl Into<String>) -> &'static str {
    Box::leak(value.into().into_boxed_str())
}
