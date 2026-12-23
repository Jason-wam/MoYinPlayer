//! 统一媒体来源：本地路径或远程 URL（http / https / rtsp / rtmp），可附带自定义请求头。
//!
//! 远程打开使用内嵌 FFmpeg 的 libavformat（不调用 CLI）：通过 `AVDictionary` 传入 `rw_timeout`、
//! `user_agent` 与 `headers`，并用中断回调在超时或取消（切换影片 / 退出）时尽快结束阻塞的打开操作。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ffmpeg::{format, Dictionary};
use ffmpeg_next as ffmpeg;

/// 远程媒体打开 / 读取超时。
pub const DEFAULT_REMOTE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaLocation {
    Local(PathBuf),
    Remote(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaSource {
    pub location: MediaLocation,
    pub headers: Vec<(String, String)>,
    /// 自定义 User-Agent；为空时沿用播放器默认 UA。
    pub user_agent: Option<String>,
}

impl MediaSource {
    pub fn local(path: impl Into<PathBuf>) -> Self {
        Self {
            location: MediaLocation::Local(path.into()),
            headers: Vec::new(),
            user_agent: None,
        }
    }

    pub fn remote(url: impl Into<String>) -> Self {
        Self {
            location: MediaLocation::Remote(url.into()),
            headers: Vec::new(),
            user_agent: None,
        }
    }

    /// 按路径判断本地文件或远程 URL（http / https / rtsp / rtmp）。
    pub fn parse(path_or_url: &str) -> Self {
        if is_remote_url(path_or_url) {
            Self::remote(path_or_url)
        } else {
            Self::local(PathBuf::from(path_or_url))
        }
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = Some(user_agent.into());
        self
    }

    pub fn is_remote(&self) -> bool {
        matches!(self.location, MediaLocation::Remote(_))
    }

    pub fn url(&self) -> Option<&str> {
        match &self.location {
            MediaLocation::Remote(url) => Some(url),
            MediaLocation::Local(_) => None,
        }
    }

    pub fn local_path(&self) -> Option<&Path> {
        match &self.location {
            MediaLocation::Local(path) => Some(path),
            MediaLocation::Remote(_) => None,
        }
    }

    pub fn display(&self) -> String {
        match &self.location {
            MediaLocation::Local(path) => path.display().to_string(),
            MediaLocation::Remote(url) => shorten_url(url),
        }
    }
}

pub fn is_remote_url(text: &str) -> bool {
    let trimmed = text.trim();
    ["http://", "https://", "rtsp://", "rtmp://"]
        .iter()
        .any(|scheme| {
            trimmed.len() >= scheme.len()
                && trimmed.as_bytes()[..scheme.len()].eq_ignore_ascii_case(scheme.as_bytes())
        })
}

/// 错误信息里使用的短地址，避免过长 URL 撑满 Toast。
pub fn shorten_url(url: &str) -> String {
    let trimmed = url.trim();
    const MAX_CHARS: usize = 72;
    if trimmed.chars().count() <= MAX_CHARS {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(MAX_CHARS - 1).collect();
        out.push('…');
        out
    }
}

/// 用内嵌 libavformat 打开媒体。远程来源应用超时、请求头与中断回调；本地来源保持原行为。
pub fn open_input(
    media: &MediaSource,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<format::context::Input, String> {
    match &media.location {
        MediaLocation::Local(path) => {
            format::input(path).map_err(|err| format!("无法打开 {}：{err}", path.display()))
        }
        MediaLocation::Remote(url) => {
            let mut options = Dictionary::new();
            let timeout_us = timeout
                .as_micros()
                .clamp(1, u128::from(u32::MAX))
                .to_string();
            options.set("rw_timeout", &timeout_us);
            options.set(
                "user_agent",
                media.user_agent.as_deref().unwrap_or("Shutter/0.2"),
            );
            if !media.headers.is_empty() {
                let joined: String = media
                    .headers
                    .iter()
                    .map(|(name, value)| format!("{name}: {value}\r\n"))
                    .collect();
                options.set("headers", &joined);
            }
            let cancel_for_check = cancel.clone();
            let deadline = Instant::now() + timeout;
            let interrupt = move || {
                cancel_for_check
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::Relaxed))
                    || Instant::now() >= deadline
            };
            match format::input_with_interrupt_and_dictionary(Path::new(url), interrupt, options) {
                Ok(input) => Ok(input),
                Err(err) => {
                    let cancelled = cancel
                        .as_ref()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed));
                    let err_text = err.to_string();
                    let lowered = err_text.to_ascii_lowercase();
                    if cancelled {
                        Err(format!("已取消打开远程媒体 {}", shorten_url(url)))
                    } else if Instant::now() >= deadline
                        || lowered.contains("timed out")
                        || lowered.contains("timeout")
                    {
                        Err(format!(
                            "打开远程媒体超时（{} 毫秒）：{}",
                            timeout.as_millis().max(1),
                            shorten_url(url)
                        ))
                    } else {
                        Err(format!("无法打开远程媒体 {}：{err_text}", shorten_url(url)))
                    }
                }
            }
        }
    }
}
