//! SMB 共享挂载与路径解析。
//!
//! macOS 通过系统 `/sbin/mount_smbfs` 把每个共享挂载到配置目录下的
//! `smb-mounts/<share-id>`，扫描与播放直接使用挂载后的本地路径；Windows 直接使用
//! UNC 路径并按需建立 `net use` 会话。卸载只清理本应用创建的挂载点。

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::model::smb::SmbShare;

/// 某个共享项对应的本地根路径（挂载点 + 可选的子目录）。
pub fn connect_share(
    config_dir: &Path,
    share: &SmbShare,
    password: Option<&str>,
) -> Result<PathBuf, String> {
    let share = share.validated()?;
    #[cfg(target_os = "macos")]
    {
        connect_macos(config_dir, &share, password)
    }
    #[cfg(target_os = "windows")]
    {
        connect_windows(config_dir, &share, password)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (config_dir, &share, password);
        Err("当前平台暂不支持自动挂载 SMB，请先手动挂载共享后在「片库来源管理 → 本地插件 → 设置目录」中添加目录".to_owned())
    }
}

/// 删除共享项时卸载本应用创建的挂载点；未挂载或卸载失败不视为错误。
pub fn unmount_share(config_dir: &Path, share_id: &str) {
    #[cfg(target_os = "macos")]
    {
        unmount_macos(config_dir, share_id);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (config_dir, share_id);
    }
}

pub fn mount_point_for(config_dir: &Path, share_id: &str) -> PathBuf {
    config_dir
        .join("smb-mounts")
        .join(sanitize_share_id(share_id))
}

pub fn sanitize_share_id(share_id: &str) -> String {
    let cleaned: String = share_id
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim_matches('_').is_empty() {
        "share".to_owned()
    } else {
        cleaned
    }
}

/// 生成 `mount_smbfs` 使用的 URL（密码做百分号编码，避免特殊字符破坏 URL 结构）。
pub fn mount_url(share: &SmbShare, password: Option<&str>) -> String {
    let host = share.host.trim();
    let share_name = percent_encode(share.share.trim());
    let user = share.username.trim();
    if user.is_empty() {
        return format!("//{host}/{share_name}");
    }
    let user = percent_encode(user);
    match password.filter(|value| !value.is_empty()) {
        Some(password) => format!("//{user}:{}@{host}/{share_name}", percent_encode(password)),
        None => format!("//{user}@{host}/{share_name}"),
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if keep {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn connect_macos(
    config_dir: &Path,
    share: &SmbShare,
    password: Option<&str>,
) -> Result<PathBuf, String> {
    let mount_point = mount_point_for(config_dir, &share.id);
    std::fs::create_dir_all(&mount_point).map_err(|err| format!("创建挂载目录失败：{err}"))?;
    let mount_point = mount_point.canonicalize().unwrap_or(mount_point);

    if !mounted_at(&mount_point) {
        let url = mount_url(share, password);
        let output = Command::new("/sbin/mount_smbfs")
            .arg(&url)
            .arg(&mount_point)
            .output()
            .map_err(|err| format!("无法调用系统 SMB 挂载工具：{err}"))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let detail = if detail.is_empty() {
                String::from_utf8_lossy(&output.stdout).trim().to_owned()
            } else {
                detail
            };
            return Err(friendly_mount_error(&detail));
        }
    }

    resolve_subpath(&mount_point, &share.path)
}

#[cfg(target_os = "macos")]
fn unmount_macos(config_dir: &Path, share_id: &str) {
    let mount_point = mount_point_for(config_dir, share_id);
    let mount_point = mount_point.canonicalize().unwrap_or(mount_point);
    if mounted_at(&mount_point) {
        let status = Command::new("/sbin/umount").arg(&mount_point).status();
        if !status.map(|s| s.success()).unwrap_or(false) {
            let _ = Command::new("/sbin/umount")
                .arg("-f")
                .arg(&mount_point)
                .status();
        }
    }
    let _ = std::fs::remove_dir(mount_point);
}

#[cfg(target_os = "macos")]
fn mounted_at(mount_point: &Path) -> bool {
    let output = match Command::new("/sbin/mount").output() {
        Ok(output) if output.status.success() => output,
        _ => return false,
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let wanted = mount_point.to_string_lossy();
    text.lines().any(|line| {
        let line = unescape_mount_path(line);
        mount_path_matches(&line, &wanted)
    })
}

#[cfg(target_os = "macos")]
fn mount_path_matches(line: &str, wanted: &str) -> bool {
    // 格式：`source on /mount/point (smbfs, local, ...)`；挂载点取最后一个 ` on ` 后到第一个 ` (` 前。
    let Some(start) = line.rfind(" on ") else {
        return false;
    };
    let rest = &line[start + 4..];
    let Some(end) = rest.rfind(" (") else {
        return false;
    };
    rest[..end].trim() == wanted
}

#[cfg(target_os = "macos")]
fn unescape_mount_path(line: &str) -> String {
    line.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\134", "\\")
}

#[cfg(target_os = "macos")]
fn friendly_mount_error(detail: &str) -> String {
    let lower = detail.to_ascii_lowercase();
    if lower.contains("permission denied") || lower.contains("authentication error") {
        "账号或密码错误，或没有访问该共享的权限".to_owned()
    } else if lower.contains("operation timed out")
        || lower.contains("no route to host")
        || lower.contains("connection refused")
        || lower.contains("host is down")
    {
        "无法连接共享主机，请检查局域网连接与地址".to_owned()
    } else if lower.contains("no such file or directory") || lower.contains("not found") {
        "主机或共享文件夹不存在".to_owned()
    } else if detail.is_empty() {
        "系统未能挂载该 SMB 共享".to_owned()
    } else {
        format!("挂载失败：{detail}")
    }
}

fn resolve_subpath(mount_point: &Path, subpath: &str) -> Result<PathBuf, String> {
    let normalized = crate::model::smb::normalize_subpath(subpath)?;
    let root = if normalized.is_empty() {
        mount_point.to_path_buf()
    } else {
        mount_point.join(&normalized)
    };
    if !root.is_dir() {
        return Err(format!("共享已挂载，但子目录不存在：{normalized}"));
    }
    Ok(root)
}

#[cfg(target_os = "windows")]
fn connect_windows(
    config_dir: &Path,
    share: &SmbShare,
    password: Option<&str>,
) -> Result<PathBuf, String> {
    let _ = config_dir;
    let base = format!(r"\\{}\{}", share.host.trim(), share.share.trim());
    if !share.username.trim().is_empty() {
        let output = Command::new("net")
            .arg("use")
            .arg(&base)
            .arg(password.unwrap_or(""))
            .arg(format!("/user:{}", share.username.trim()))
            .arg("/persistent:no")
            .output()
            .map_err(|err| format!("无法调用系统网络共享工具：{err}"))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let detail = if detail.is_empty() {
                String::from_utf8_lossy(&output.stdout).trim().to_owned()
            } else {
                detail
            };
            return Err(format!("连接共享失败：{detail}"));
        }
    }
    let root = PathBuf::from(base);
    resolve_subpath(&root, &share.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share() -> SmbShare {
        SmbShare {
            id: "share-1".to_owned(),
            name: "客厅 NAS".to_owned(),
            host: "192.168.1.20".to_owned(),
            share: "电影 库".to_owned(),
            path: " Movies ".to_owned(),
            username: "jason".to_owned(),
        }
    }

    #[test]
    fn mount_url_encodes_credentials_and_share() {
        let url = mount_url(&share(), Some("p@ss:word"));
        assert_eq!(
            url,
            "//jason:p%40ss%3Aword@192.168.1.20/%E7%94%B5%E5%BD%B1%20%E5%BA%93"
        );
        assert_eq!(
            mount_url(&share(), None),
            "//jason@192.168.1.20/%E7%94%B5%E5%BD%B1%20%E5%BA%93"
        );
    }

    #[test]
    fn mount_point_sanitizes_ids() {
        let root = Path::new("/tmp/config");
        assert_eq!(
            mount_point_for(root, "share-1"),
            root.join("smb-mounts").join("share-1")
        );
        assert_eq!(
            mount_point_for(root, "../bad/id"),
            root.join("smb-mounts").join("___bad_id")
        );
    }

    #[test]
    fn subpath_resolution_requires_existing_directory() {
        let tmp = std::env::temp_dir().join(format!("moyin-smb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("movies")).unwrap();
        assert_eq!(resolve_subpath(&tmp, "movies").unwrap(), tmp.join("movies"));
        assert!(resolve_subpath(&tmp, "missing").is_err());
        assert!(resolve_subpath(&tmp, "../secret").is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
