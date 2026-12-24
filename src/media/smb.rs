//! SMB 共享挂载与路径解析。
//!
//! macOS 通过系统 `/sbin/mount_smbfs` 把每个共享挂载到配置目录下的
//! `smb-mounts/<share-id>`，扫描与播放直接使用挂载后的本地路径；Windows 直接使用
//! UNC 路径并按需建立 `net use` 会话。卸载只清理本应用创建的挂载点。
//!
//! 共享名留空时会在连接阶段自动发现主机上的共享文件夹（例如 Windows 的 `D$`），
//! 过滤系统共享后逐个挂载 / 扫描。

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::model::smb::{SmbEntry, SmbShare};

/// 一个实际连接成功的共享根目录及其展示标签（留空共享名时可能展开为多个）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectedShare {
    pub path: PathBuf,
    pub label: String,
}

/// 某个共享项对应的本地根路径（挂载点 + 可选的子目录）。
pub fn connect_share(
    config_dir: &Path,
    share: &SmbShare,
    password: Option<&str>,
) -> Result<PathBuf, String> {
    connect_share_roots(config_dir, share, password)?
        .into_iter()
        .next()
        .map(|root| root.path)
        .ok_or_else(|| "没有可用的 SMB 共享".to_owned())
}

/// 连接共享并返回全部可扫描的根目录；共享名留空时自动发现并展开多个共享。
pub fn connect_share_roots(
    config_dir: &Path,
    share: &SmbShare,
    password: Option<&str>,
) -> Result<Vec<ConnectedShare>, String> {
    let share = share.validated()?;
    #[cfg(target_os = "macos")]
    {
        connect_macos_roots(config_dir, &share, password)
    }
    #[cfg(target_os = "windows")]
    {
        connect_windows_roots(config_dir, &share, password)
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
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '$') {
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

/// 解析 `smbutil view` / `net view` 的共享列表输出：跳过表头、协议 / 打印共享与系统共享。
fn parse_discovered_shares(text: &str) -> Vec<String> {
    let mut rows = false;
    let mut names: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().all(|ch| ch == '-' || ch.is_whitespace()) && trimmed.contains('-') {
            rows = true;
            continue;
        }
        if !rows {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let mut kind = "";
        let mut name = None;
        for candidate in ["disk", "pipe", "printer"] {
            let marker = format!(" {candidate}");
            if let Some(index) = lower.find(&marker) {
                let trimmed_name = trimmed[..index].trim();
                if !trimmed_name.is_empty() {
                    name = Some(trimmed_name.to_owned());
                    kind = candidate;
                }
                break;
            }
        }
        let name = match name.or_else(|| trimmed.split_whitespace().next().map(str::to_owned)) {
            Some(name) if !name.is_empty() => name,
            _ => continue,
        };
        if matches!(kind, "pipe" | "printer") || is_ignored_discovered_share(&name) {
            continue;
        }
        if !names
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&name))
        {
            names.push(name);
        }
    }
    names
}

/// 有普通（非隐藏）共享时只扫描这些共享；仅存在 `D$` 这类盘符管理共享时仍保留。
#[allow(dead_code)]
fn prefer_visible_shares(names: Vec<String>) -> Vec<String> {
    let visible: Vec<String> = names
        .iter()
        .filter(|name| !name.ends_with('$'))
        .cloned()
        .collect();
    if visible.is_empty() {
        names
    } else {
        visible
    }
}

#[allow(dead_code)]
fn is_ignored_discovered_share(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_uppercase().as_str(),
        "IPC$" | "PRINT$" | "ADMIN$" | "C$"
    )
}

#[cfg(target_os = "macos")]
fn connect_macos_roots(
    config_dir: &Path,
    share: &SmbShare,
    password: Option<&str>,
) -> Result<Vec<ConnectedShare>, String> {
    if !share.share.trim().is_empty() {
        let path = connect_macos(config_dir, share, password)?;
        return Ok(vec![ConnectedShare {
            path,
            label: share.display_name(),
        }]);
    }

    let names = discover_macos_shares(share, password)?;
    let root_dir = mount_point_for(config_dir, &share.id);
    std::fs::create_dir_all(&root_dir).map_err(|err| format!("创建挂载目录失败：{err}"))?;
    let root_dir = root_dir.canonicalize().unwrap_or(root_dir);
    let base_label = share.display_name();
    let mut roots = Vec::new();
    let mut errors = Vec::new();
    for name in names {
        let child = SmbShare {
            share: name.clone(),
            ..share.clone()
        };
        let mount_point = root_dir.join(sanitize_share_id(&name));
        if let Err(err) = std::fs::create_dir_all(&mount_point) {
            errors.push(format!("{name}：创建挂载目录失败：{err}"));
            continue;
        }
        let mount_point = mount_point.canonicalize().unwrap_or(mount_point);
        if let Err(err) = mount_macos_at(&mount_point, &child, password) {
            errors.push(format!("{name}：{err}"));
            continue;
        }
        match resolve_subpath(&mount_point, &child.path) {
            Ok(path) => roots.push(ConnectedShare {
                path,
                label: format!("{base_label}/{name}"),
            }),
            Err(err) => errors.push(format!("{name}：{err}")),
        }
    }
    if roots.is_empty() {
        return Err(if errors.is_empty() {
            "未发现可用的共享文件夹，请手动填写共享名（如 Windows 的 D$）".to_owned()
        } else {
            errors.join("；")
        });
    }
    Ok(roots)
}

#[cfg(target_os = "macos")]
fn run_smbutil_view(target: &str, guest: bool) -> Result<String, String> {
    let mut command = Command::new("/usr/bin/smbutil");
    command.arg("view").arg("-N");
    if guest {
        command.arg("-G");
    }
    command.arg(target);
    let output = command
        .output()
        .map_err(|err| format!("无法调用系统 SMB 发现工具：{err}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let detail = if detail.is_empty() {
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    } else {
        detail
    };
    let detail = detail.lines().next().unwrap_or("").trim().to_owned();
    Err(if detail.is_empty() {
        "自动发现共享失败，请手动填写共享名".to_owned()
    } else if detail.to_ascii_lowercase().contains("authentication error") {
        "自动发现共享失败：账号或密码错误（Windows 请填账号密码而非 PIN），可尝试留空共享名自动发现"
            .to_owned()
    } else {
        format!("自动发现共享失败：{detail}")
    })
}

#[cfg(target_os = "macos")]
fn discover_macos_shares(share: &SmbShare, password: Option<&str>) -> Result<Vec<String>, String> {
    let host = share.host.trim();
    let user = share.username.trim();
    let mut target = String::from("//");
    if !user.is_empty() {
        target.push_str(&percent_encode(user));
        if let Some(password) = password.filter(|value| !value.is_empty()) {
            target.push(':');
            target.push_str(&percent_encode(password));
        }
        target.push('@');
    }
    target.push_str(host);

    let guest_target = format!("//{host}");
    let has_credentials = !user.is_empty() || password.filter(|value| !value.is_empty()).is_some();
    let is_guest_target = target == guest_target;
    let mut first_error = None;
    let mut output = None;
    if !is_guest_target {
        match run_smbutil_view(&target, false) {
            Ok(text) => output = Some(text),
            Err(err) => first_error = Some(err),
        }
    }
    if output.is_none() {
        // 保存的账号密码被主机拒绝时，Windows 常仍允许访客枚举共享列表；先兜底尝试访客。
        match run_smbutil_view(&guest_target, true) {
            Ok(text) => {
                if has_credentials {
                    eprintln!("SMB 凭据认证失败，已改用访客枚举共享列表");
                }
                output = Some(text);
            }
            Err(guest_err) => {
                return Err(first_error.unwrap_or(guest_err));
            }
        }
    }
    let names = prefer_visible_shares(parse_discovered_shares(output.as_deref().unwrap_or("")));
    if names.is_empty() {
        return Err("未发现可用的共享文件夹，请手动填写共享名（如 Windows 的 D$）".to_owned());
    }
    Ok(names)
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
    mount_macos_at(&mount_point, share, password)?;
    resolve_subpath(&mount_point, &share.path)
}

#[cfg(target_os = "macos")]
fn guest_mount_url(share: &SmbShare) -> String {
    format!(
        "//{}/{}",
        share.host.trim(),
        percent_encode(share.share.trim())
    )
}

#[cfg(target_os = "macos")]
fn run_mount_smbfs(url: &str, mount_point: &Path) -> Result<(), String> {
    let output = Command::new("/sbin/mount_smbfs")
        .arg("-N")
        .arg(url)
        .arg(mount_point)
        .output()
        .map_err(|err| format!("无法调用系统 SMB 挂载工具：{err}"))?;
    if output.status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let detail = if detail.is_empty() {
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    } else {
        detail
    };
    Err(friendly_mount_error(&detail))
}

#[cfg(target_os = "macos")]
fn mount_macos_at(
    mount_point: &Path,
    share: &SmbShare,
    password: Option<&str>,
) -> Result<(), String> {
    if mounted_at(mount_point) {
        return Ok(());
    }
    let url = mount_url(share, password);
    match run_mount_smbfs(&url, mount_point) {
        Ok(()) => Ok(()),
        Err(err) => {
            let has_credentials = !share.username.trim().is_empty()
                || password.filter(|value| !value.is_empty()).is_some();
            if has_credentials {
                // 账号密码不可用时，尝试以访客身份挂载（部分 Windows 共享允许访客只读访问）。
                if run_mount_smbfs(&guest_mount_url(share), mount_point).is_ok() {
                    return Ok(());
                }
            }
            Err(err)
        }
    }
}

#[cfg(target_os = "macos")]
fn unmount_macos(config_dir: &Path, share_id: &str) {
    let root = mount_point_for(config_dir, share_id);
    let root = root.canonicalize().unwrap_or(root);
    let mut points = mounted_points_under(&root);
    // 先卸载更深的子挂载点（自动发现共享时每个共享挂在 root 的子目录）。
    points.sort_by_key(|path| std::cmp::Reverse(path.as_os_str().len()));
    for point in points {
        unmount_macos_point(&point);
    }
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(target_os = "macos")]
fn unmount_macos_point(point: &Path) {
    let status = Command::new("/sbin/umount").arg(point).status();
    if !status.map(|s| s.success()).unwrap_or(false) {
        let _ = Command::new("/sbin/umount").arg("-f").arg(point).status();
    }
}

#[cfg(target_os = "macos")]
fn mounted_at(mount_point: &Path) -> bool {
    mounted_points_under(mount_point)
        .iter()
        .any(|point| point == mount_point)
}

#[cfg(target_os = "macos")]
fn mounted_points_under(root: &Path) -> Vec<PathBuf> {
    let output = match Command::new("/sbin/mount").output() {
        Ok(output) if output.status.success() => output,
        _ => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .filter_map(|line| mount_point_from_line(line).map(PathBuf::from))
        .filter(|point| point == root || point.starts_with(root))
        .collect()
}

#[cfg(target_os = "macos")]
fn mount_point_from_line(line: &str) -> Option<String> {
    let line = unescape_mount_path(line);
    let start = line.rfind(" on ")?;
    let rest = &line[start + 4..];
    let end = rest.rfind(" (")?;
    Some(rest[..end].trim().to_owned())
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
        "账号或密码错误，或没有访问该共享的权限（Windows 请填账号密码而非 PIN）".to_owned()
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

#[cfg(target_os = "windows")]
fn connect_windows_roots(
    config_dir: &Path,
    share: &SmbShare,
    password: Option<&str>,
) -> Result<Vec<ConnectedShare>, String> {
    if !share.share.trim().is_empty() {
        let path = connect_windows(config_dir, share, password)?;
        return Ok(vec![ConnectedShare {
            path,
            label: share.display_name(),
        }]);
    }

    let names = discover_windows_shares(share, password)?;
    let base_label = share.display_name();
    let mut roots = Vec::new();
    let mut errors = Vec::new();
    for name in names {
        let child = SmbShare {
            share: name.clone(),
            ..share.clone()
        };
        match connect_windows(config_dir, &child, password) {
            Ok(path) => roots.push(ConnectedShare {
                path,
                label: format!("{base_label}/{name}"),
            }),
            Err(err) => errors.push(format!("{name}：{err}")),
        }
    }
    if roots.is_empty() {
        return Err(if errors.is_empty() {
            "未发现可用的共享文件夹，请手动填写共享名（如 Windows 的 D$）".to_owned()
        } else {
            errors.join("；")
        });
    }
    Ok(roots)
}

#[cfg(target_os = "windows")]
fn discover_windows_shares(
    share: &SmbShare,
    password: Option<&str>,
) -> Result<Vec<String>, String> {
    let host = share.host.trim();
    let user = share.username.trim();
    if !user.is_empty() {
        let ipc = format!(r"\\{host}\IPC$");
        let _ = Command::new("net")
            .arg("use")
            .arg(&ipc)
            .arg(password.unwrap_or(""))
            .arg(format!("/user:{user}"))
            .arg("/persistent:no")
            .output();
    }
    let output = Command::new("net")
        .arg("view")
        .arg(format!(r"\\{host}"))
        .arg("/all")
        .output()
        .map_err(|err| format!("无法调用系统网络共享工具：{err}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if detail.is_empty() {
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        } else {
            detail
        };
        let detail = detail.lines().next().unwrap_or("").trim();
        return Err(if detail.is_empty() {
            "自动发现共享失败，请手动填写共享名".to_owned()
        } else {
            format!("自动发现共享失败：{detail}")
        });
    }
    let names = prefer_visible_shares(parse_discovered_shares(&String::from_utf8_lossy(
        &output.stdout,
    )));
    if names.is_empty() {
        return Err("未发现可用的共享文件夹，请手动填写共享名（如 Windows 的 D$）".to_owned());
    }
    Ok(names)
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

/// 读取单个目录的直接子项（文件夹 + 视频文件），不递归；供 SMB 按需浏览使用。
pub fn read_directory(path: &Path) -> Result<Vec<SmbEntry>, String> {
    let read = std::fs::read_dir(path).map_err(|err| format!("无法读取文件夹：{err}"))?;
    let mut dirs: Vec<SmbEntry> = Vec::new();
    let mut files: Vec<SmbEntry> = Vec::new();
    for item in read.flatten() {
        let name = item.file_name();
        let name = name.to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(file_type) = item.file_type() else {
            continue;
        };
        let entry_path = item.path();
        if file_type.is_dir() {
            dirs.push(SmbEntry {
                name,
                path: entry_path.to_string_lossy().into_owned(),
                is_dir: true,
            });
        } else if file_type.is_file() && crate::media::probe::is_video_file(&entry_path) {
            files.push(SmbEntry {
                name,
                path: entry_path.to_string_lossy().into_owned(),
                is_dir: false,
            });
        }
    }
    dirs.sort_by_key(|a| a.name.to_lowercase());
    files.sort_by_key(|a| a.name.to_lowercase());
    dirs.extend(files);
    dirs.truncate(1000);
    Ok(dirs)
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
        // Windows 盘符共享名（D$）在挂载目录中保留盘符含义。
        assert_eq!(sanitize_share_id("D$"), "D$");
        assert_eq!(
            mount_point_for(root, "D$"),
            root.join("smb-mounts").join("D$")
        );
    }

    #[test]
    fn discovery_parser_handles_macos_and_windows_lists() {
        let mac = "Share        Type    Comments\n\
-------------------------------\n\
IPC$         Pipe\n\
C$           Disk\n\
D$           Disk    默认共享\n\
My Movies    Disk\n\
print$       Printer\n";
        assert_eq!(parse_discovered_shares(mac), vec!["D$", "My Movies"]);

        let windows = "在 \\\\PC 的共享资源\n\
共享名  类型  使用为  注释\n\
-------------------------------------------------------------------------------\n\
admin$  磁盘\n\
C$      磁盘\n\
D$      磁盘\n\
IPC$    IPC\n\
Work    磁盘\n";
        assert_eq!(parse_discovered_shares(windows), vec!["D$", "Work"]);
        assert_eq!(
            prefer_visible_shares(vec!["D$".to_owned(), "Work".to_owned()]),
            vec!["Work"]
        );
        assert_eq!(
            prefer_visible_shares(vec!["D$".to_owned()]),
            vec!["D$".to_owned()]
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
