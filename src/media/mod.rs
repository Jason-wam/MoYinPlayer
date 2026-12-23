//! 媒体层（M2）：内嵌 FFmpeg 探测与解码、cpal 音频输出、真实文件夹扫描、外挂字幕。

pub mod bilibili;
pub mod danmaku;
pub mod douyin;
pub mod douyin_sign;
pub mod engine;
pub mod jellyfin;
pub mod probe;
pub mod scan;
pub mod smb;
pub mod source;
pub mod srt;

pub use engine::{EngineSnapshot, FrameData, MediaEngine};
pub use probe::ProbeInfo;
pub use scan::{
    meta_for, scan_folder, scan_folders, FilmMediaMeta, ScanOutcome, ScanRoot, ScannedFilm,
    ThumbData,
};
pub use source::{is_remote_url, MediaLocation, MediaSource};
