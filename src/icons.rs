//! 墨映 MOYIN 图标集：来自设计稿的 27 枚 Phosphor 实心图标。
//!
//! 图标在启动时由 SVG 渲染成白色透明纹理，绘制时按需 tint 成目标颜色。

use eframe::egui::{Painter, Rect};

use crate::assets::Assets;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    ArrowsOut,
    Bookmark,
    Check,
    Clock,
    ClosedCaptioning,
    Eject,
    FilmStrip,
    FolderOpen,
    Forward,
    Gear,
    HardDrives,
    Heart,
    ListPlus,
    Search,
    MonitorPlay,
    Pause,
    Play,
    Queue,
    Rewind,
    SkipBack,
    SkipForward,
    Sliders,
    SpeakerHigh,
    SpeakerSlash,
    TextAa,
    Waveform,
    X,
}

impl Icon {
    pub const ALL: [Self; 27] = [
        Self::ArrowsOut,
        Self::Bookmark,
        Self::Check,
        Self::Clock,
        Self::ClosedCaptioning,
        Self::Eject,
        Self::FilmStrip,
        Self::FolderOpen,
        Self::Forward,
        Self::Gear,
        Self::HardDrives,
        Self::Heart,
        Self::ListPlus,
        Self::Search,
        Self::MonitorPlay,
        Self::Pause,
        Self::Play,
        Self::Queue,
        Self::Rewind,
        Self::SkipBack,
        Self::SkipForward,
        Self::Sliders,
        Self::SpeakerHigh,
        Self::SpeakerSlash,
        Self::TextAa,
        Self::Waveform,
        Self::X,
    ];

    /// 与 assets/icons/<name>.svg 对应的文件名。
    pub const fn key(self) -> &'static str {
        match self {
            Self::ArrowsOut => "arrows-out",
            Self::Bookmark => "bookmark",
            Self::Check => "check",
            Self::Clock => "clock-counter-clockwise",
            Self::ClosedCaptioning => "closed-captioning",
            Self::Eject => "eject",
            Self::FilmStrip => "film-strip",
            Self::FolderOpen => "folder-open",
            Self::Forward => "forward",
            Self::Gear => "gear",
            Self::HardDrives => "hard-drives",
            Self::Heart => "heart",
            Self::ListPlus => "list-plus",
            Self::Search => "magnifying-glass",
            Self::MonitorPlay => "monitor-play",
            Self::Pause => "pause",
            Self::Play => "play",
            Self::Queue => "queue",
            Self::Rewind => "rewind",
            Self::SkipBack => "skip-back",
            Self::SkipForward => "skip-forward",
            Self::Sliders => "sliders",
            Self::SpeakerHigh => "speaker-high",
            Self::SpeakerSlash => "speaker-slash",
            Self::TextAa => "text-aa",
            Self::Waveform => "waveform",
            Self::X => "x",
        }
    }

    pub const fn svg(self) -> &'static str {
        match self {
            Self::ArrowsOut => include_str!("../assets/icons/arrows-out.svg"),
            Self::Bookmark => include_str!("../assets/icons/bookmark.svg"),
            Self::Check => include_str!("../assets/icons/check.svg"),
            Self::Clock => include_str!("../assets/icons/clock-counter-clockwise.svg"),
            Self::ClosedCaptioning => include_str!("../assets/icons/closed-captioning.svg"),
            Self::Eject => include_str!("../assets/icons/eject.svg"),
            Self::FilmStrip => include_str!("../assets/icons/film-strip.svg"),
            Self::FolderOpen => include_str!("../assets/icons/folder-open.svg"),
            Self::Forward => include_str!("../assets/icons/forward.svg"),
            Self::Gear => include_str!("../assets/icons/gear.svg"),
            Self::HardDrives => include_str!("../assets/icons/hard-drives.svg"),
            Self::Heart => include_str!("../assets/icons/heart.svg"),
            Self::ListPlus => include_str!("../assets/icons/list-plus.svg"),
            Self::Search => include_str!("../assets/icons/magnifying-glass.svg"),
            Self::MonitorPlay => include_str!("../assets/icons/monitor-play.svg"),
            Self::Pause => include_str!("../assets/icons/pause.svg"),
            Self::Play => include_str!("../assets/icons/play.svg"),
            Self::Queue => include_str!("../assets/icons/queue.svg"),
            Self::Rewind => include_str!("../assets/icons/rewind.svg"),
            Self::SkipBack => include_str!("../assets/icons/skip-back.svg"),
            Self::SkipForward => include_str!("../assets/icons/skip-forward.svg"),
            Self::Sliders => include_str!("../assets/icons/sliders.svg"),
            Self::SpeakerHigh => include_str!("../assets/icons/speaker-high.svg"),
            Self::SpeakerSlash => include_str!("../assets/icons/speaker-slash.svg"),
            Self::TextAa => include_str!("../assets/icons/text-aa.svg"),
            Self::Waveform => include_str!("../assets/icons/waveform.svg"),
            Self::X => include_str!("../assets/icons/x.svg"),
        }
    }
}

/// 在 rect 内绘制指定颜色的图标。
pub fn paint(
    painter: &Painter,
    assets: &Assets,
    icon: Icon,
    rect: Rect,
    color: eframe::egui::Color32,
) {
    let uv = Rect::from_min_max((0.0, 0.0).into(), (1.0, 1.0).into());
    painter.image(assets.icon(icon), rect, uv, color);
}
