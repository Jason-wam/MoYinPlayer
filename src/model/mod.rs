//! 应用状态模型：影片元数据、片库筛选与播放状态。
//!
//! S1 先落地纯数据与纯函数，后续 S2–S4 的交互直接在这层之上接入。

pub mod bilibili;
pub mod collection;
pub mod config;
pub mod danmaku;
pub mod douyin;
pub mod film;
pub mod history;
pub mod hongguo;
pub mod jellyfin;
pub mod maccms;
pub mod library;
pub mod playback;
pub mod plugin;
pub mod smb;
pub mod text;
