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
    /// CENC / AES-CTR 内容密钥（十六进制）；仅红果短剧等受保护流使用。
    pub decryption_key: Option<String>,
}

impl MediaSource {
    pub fn local(path: impl Into<PathBuf>) -> Self {
        Self {
            location: MediaLocation::Local(path.into()),
            headers: Vec::new(),
            user_agent: None,
            decryption_key: None,
        }
    }

    pub fn remote(url: impl Into<String>) -> Self {
        Self {
            location: MediaLocation::Remote(url.into()),
            headers: Vec::new(),
            user_agent: None,
            decryption_key: None,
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

    pub fn with_decryption_key(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        if !key.trim().is_empty() {
            self.decryption_key = Some(key.trim().to_owned());
        }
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
    open_input_with_abort(media, timeout, cancel, None)
}

/// 同 [`open_input`]，额外支持一个「临时中断」标志：播放期间 seek / 切换音轨 / 替换读取线程时
/// 置位即可打断阻塞中的网络读取；交由调用方在重置 FFmpeg 读取状态前自行清除。
pub fn open_input_with_abort(
    media: &MediaSource,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
    io_abort: Option<Arc<AtomicBool>>,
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
            let abort_for_check = io_abort.clone();
            let deadline = Arc::new(OpenDeadline::new(timeout));
            let deadline_for_check = deadline.clone();
            let interrupt = move || {
                deadline_for_check
                    .interrupt(cancel_for_check.as_deref(), abort_for_check.as_deref())
            };
            match format::input_with_interrupt_and_dictionary(Path::new(url), interrupt, options) {
                Ok(input) => {
                    deadline.disarm();
                    Ok(input)
                }
                Err(err) => {
                    let cancelled = cancel
                        .as_ref()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed));
                    let aborted = io_abort
                        .as_ref()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed));
                    let err_text = err.to_string();
                    let lowered = err_text.to_ascii_lowercase();
                    if cancelled || aborted {
                        Err(format!("已取消打开远程媒体 {}", shorten_url(url)))
                    } else if deadline.past_deadline()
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

/// 打开阶段的超时守卫：中断回调同时检查取消标志与打开截止时间。
/// 打开成功后必须调用 [`Self::disarm`]——libavformat 会在后续读取期间继续持有该回调，
/// 若不解除截止时间，远程流播放到超时时刻后每次读取都会被中断，表现为画面永久卡在缓冲。
struct OpenDeadline {
    deadline: Instant,
    armed: AtomicBool,
}

impl OpenDeadline {
    fn new(timeout: Duration) -> Self {
        Self {
            deadline: Instant::now() + timeout,
            armed: AtomicBool::new(true),
        }
    }

    fn interrupt(&self, cancel: Option<&AtomicBool>, io_abort: Option<&AtomicBool>) -> bool {
        cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
            || io_abort.is_some_and(|flag| flag.load(Ordering::Relaxed))
            || (self.armed.load(Ordering::Relaxed) && Instant::now() >= self.deadline)
    }

    fn disarm(&self) {
        self.armed.store(false, Ordering::Relaxed);
    }

    fn past_deadline(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn open_deadline_disarms_after_open_and_keeps_cancel_alive() {
        let deadline = OpenDeadline::new(Duration::from_millis(20));
        thread::sleep(Duration::from_millis(35));
        assert!(
            deadline.interrupt(None, None),
            "打开阶段超时后应中断阻塞的打开操作"
        );
        deadline.disarm();
        assert!(
            !deadline.interrupt(None, None),
            "打开成功后读取阶段不应再被打开截止时间打断"
        );
        let cancel = AtomicBool::new(false);
        assert!(!deadline.interrupt(Some(&cancel), None));
        cancel.store(true, Ordering::Relaxed);
        assert!(
            deadline.interrupt(Some(&cancel), None),
            "取消标志在读取阶段仍应生效"
        );
        let cancel = AtomicBool::new(false);
        let io_abort = AtomicBool::new(false);
        io_abort.store(true, Ordering::Relaxed);
        assert!(
            deadline.interrupt(Some(&cancel), Some(&io_abort)),
            "临时中断标志在读取阶段应能打断当前读取"
        );
    }
}
