//! SMB / 局域网共享来源模型：多个共享项的非敏感配置、运行状态与凭据槽位。
//!
//! 密码独立保存在 `credentials.json` 的 `smb:<share-id>` 槽位（0600），
//! `state.json` 只保存名称、主机、共享名、子目录与用户名。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use super::jellyfin;

pub const MAX_SHARES: usize = 16;

/// 一个 SMB 共享设备 / 共享项（不含密码）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmbShare {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub host: String,
    pub share: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub username: String,
}

impl SmbShare {
    /// 展示名称：用户未命名时使用 `host/share`；共享名留空（自动发现）时只显示 host。
    pub fn display_name(&self) -> String {
        let name = self.name.trim();
        if !name.is_empty() {
            return name.to_owned();
        }
        let host = self.host.trim().trim_matches('/');
        let share = self.share.trim().trim_matches('/');
        if share.is_empty() {
            host.to_owned()
        } else {
            format!("{host}/{share}")
        }
    }

    /// 列表里的地址摘要：`host/share[/subpath]`；共享名留空时显示 `host/*[/subpath]`。
    pub fn endpoint(&self) -> String {
        let host = self.host.trim().trim_matches('/');
        let share = self.share.trim().trim_matches('/');
        let path = self.path.trim().trim_matches('/');
        let mut out = if share.is_empty() {
            host.to_owned()
        } else {
            format!("{host}/{share}")
        };
        if !path.is_empty() {
            if share.is_empty() {
                out.push_str("/*");
            }
            out.push('/');
            out.push_str(path);
        }
        out
    }

    /// 校验并规整字段；空主机 / 空共享名或含路径穿越的子目录会返回错误。
    pub fn validated(&self) -> Result<Self, String> {
        let id = self.id.trim();
        if id.is_empty() {
            return Err("共享项缺少内部标识，请重新添加".to_owned());
        }
        let host = self.host.trim().trim_matches('/');
        if host.is_empty() {
            return Err("请填写主机地址或局域网 IP".to_owned());
        }
        if host
            .chars()
            .any(|ch| ch.is_whitespace() || ch == '/' || ch == '\\')
        {
            return Err("主机地址不能包含空格、斜杠或反斜杠".to_owned());
        }
        let share = self.share.trim().trim_matches('/');
        // 共享名允许留空：扫描时自动发现主机上的共享文件夹（如 Windows 的 D$）。
        if share
            .chars()
            .any(|ch| ch == '/' || ch == '\\' || ch.is_control())
        {
            return Err("共享名不能包含斜杠或控制字符".to_owned());
        }
        let path = normalize_subpath(&self.path)?;
        let name = self.name.trim();
        let name = if name.is_empty() {
            if share.is_empty() {
                host.to_owned()
            } else {
                format!("{host}/{share}")
            }
        } else {
            name.to_owned()
        };
        Ok(Self {
            id: id.to_owned(),
            name,
            host: host.to_owned(),
            share: share.to_owned(),
            path,
            username: self.username.trim().to_owned(),
        })
    }
}

/// 规整 SMB 子目录：统一 `/`、去掉首尾斜杠，拒绝 `..` 与 NUL。
pub fn normalize_subpath(path: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    let unified = path.replace('\\', "/");
    for raw in unified.split('/') {
        let part = raw.trim();
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err("子目录不能包含 ..".to_owned());
        }
        if part.contains('\0') {
            return Err("子目录包含非法字符".to_owned());
        }
        parts.push(part);
    }
    Ok(parts.join("/"))
}

/// `state.json` 中的 SMB 来源配置。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SmbPrefs {
    pub shares: Vec<SmbShare>,
}

impl SmbPrefs {
    pub fn normalized(mut self) -> Self {
        let mut seen = std::collections::BTreeSet::new();
        self.shares = self
            .shares
            .into_iter()
            .filter_map(|share| share.validated().ok())
            .filter(|share| seen.insert(share.id.clone()))
            .take(MAX_SHARES)
            .collect();
        self
    }

    pub fn is_empty(&self) -> bool {
        self.shares.is_empty()
    }

    pub fn share(&self, id: &str) -> Option<&SmbShare> {
        self.shares.iter().find(|share| share.id == id)
    }
}

/// SMB 来源运行状态（由扫描任务维护，不写入 `state.json`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SmbStatus {
    #[default]
    Unconfigured,
    Configured,
    Scanning,
    Ready {
        shares: usize,
        films: usize,
        failed: usize,
    },
    Failed {
        message: String,
    },
}

/// 一个已连接的 SMB 根目录（共享名留空时会展开为多个根）及其展示标签。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmbRoot {
    pub label: String,
    pub path: String,
}

/// SMB 目录中的一个条目：文件夹或视频文件（文件路径即影片 id）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmbEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

/// 单个 SMB 文件夹的按需加载状态。
#[derive(Clone, Debug, Default)]
pub struct SmbListing {
    pub entries: Vec<SmbEntry>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct SmbBrowse {
    roots: Vec<SmbRoot>,
    listings: HashMap<String, SmbListing>,
}

fn browse() -> &'static RwLock<SmbBrowse> {
    static BROWSE: OnceLock<RwLock<SmbBrowse>> = OnceLock::new();
    BROWSE.get_or_init(|| RwLock::new(SmbBrowse::default()))
}

/// 安装一次 SMB 连接得到的根目录及其顶层列表；旧的目录缓存全部丢弃。
pub fn install_browse(roots: Vec<SmbRoot>, listings: Vec<(String, Vec<SmbEntry>)>) {
    let mut map = HashMap::new();
    for (path, entries) in listings {
        map.insert(
            path,
            SmbListing {
                entries,
                loaded: true,
                loading: false,
                error: None,
            },
        );
    }
    if let Ok(mut guard) = browse().write() {
        *guard = SmbBrowse {
            roots,
            listings: map,
        };
    }
}

/// 清空 SMB 浏览缓存（重新连接 / 删除共享时使用）。
pub fn clear_browse() {
    if let Ok(mut guard) = browse().write() {
        guard.roots.clear();
        guard.listings.clear();
    }
}

pub fn roots() -> Vec<SmbRoot> {
    browse()
        .read()
        .map(|guard| guard.roots.clone())
        .unwrap_or_default()
}

/// 找到包含该绝对路径的 SMB 根（取最长前缀），用于标记影片来源。
pub fn root_for_path(path: &str) -> Option<SmbRoot> {
    let path = Path::new(path);
    let guard = browse().read().ok()?;
    guard
        .roots
        .iter()
        .filter(|root| path.starts_with(Path::new(&root.path)))
        .max_by_key(|root| root.path.len())
        .cloned()
}

pub fn listing(path: &str) -> Option<SmbListing> {
    browse()
        .read()
        .ok()
        .and_then(|guard| guard.listings.get(path).cloned())
}

pub fn dir_loaded(path: &str) -> bool {
    browse()
        .read()
        .ok()
        .and_then(|guard| guard.listings.get(path).map(|item| item.loaded))
        .unwrap_or(false)
}

pub fn dir_loading(path: &str) -> bool {
    browse()
        .read()
        .ok()
        .and_then(|guard| guard.listings.get(path).map(|item| item.loading))
        .unwrap_or(false)
}

pub fn dir_error(path: &str) -> Option<String> {
    browse()
        .read()
        .ok()
        .and_then(|guard| guard.listings.get(path).and_then(|item| item.error.clone()))
}

/// 当前目录里已经列出的直接视频文件数（用于文件夹卡片角标）。
pub fn dir_video_count(path: &str) -> usize {
    browse()
        .read()
        .ok()
        .and_then(|guard| {
            guard
                .listings
                .get(path)
                .map(|item| item.entries.iter().filter(|entry| !entry.is_dir).count())
        })
        .unwrap_or(0)
}

/// 开始加载某个文件夹；已加载或正在加载时返回 false。
pub fn mark_dir_loading(path: &str) -> bool {
    let Ok(mut guard) = browse().write() else {
        return false;
    };
    if let Some(existing) = guard.listings.get(path) {
        if existing.loaded || existing.loading {
            return false;
        }
    }
    guard.listings.insert(
        path.to_owned(),
        SmbListing {
            entries: Vec::new(),
            loaded: false,
            loading: true,
            error: None,
        },
    );
    true
}

pub fn finish_dir_loading(path: &str, entries: Vec<SmbEntry>) {
    if let Ok(mut guard) = browse().write() {
        guard.listings.insert(
            path.to_owned(),
            SmbListing {
                entries,
                loaded: true,
                loading: false,
                error: None,
            },
        );
    }
}

pub fn fail_dir_loading(path: &str, error: String) {
    if let Ok(mut guard) = browse().write() {
        guard.listings.insert(
            path.to_owned(),
            SmbListing {
                entries: Vec::new(),
                loaded: false,
                loading: false,
                error: Some(error),
            },
        );
    }
}

/// 清除某个文件夹的失败状态，允许用户点击重试。
pub fn clear_dir_error(path: &str) -> bool {
    let Ok(mut guard) = browse().write() else {
        return false;
    };
    if let Some(existing) = guard.listings.get(path) {
        if existing.error.is_none() {
            return false;
        }
    } else {
        return false;
    }
    guard.listings.remove(path);
    true
}

/// 当前浏览目标是否尚未加载（用于显示「正在加载文件夹…」）。
pub fn is_loading_path(path: Option<&str>) -> bool {
    let guard = match browse().read() {
        Ok(guard) => guard,
        Err(_) => return false,
    };
    match path {
        Some(path) => guard
            .listings
            .get(path)
            .is_some_and(|listing| listing.loading),
        None => guard
            .roots
            .iter()
            .any(|root| guard.listings.get(&root.path).is_some_and(|l| l.loading)),
    }
}

static PREFS: RwLock<SmbPrefs> = RwLock::new(SmbPrefs { shares: Vec::new() });
static STATUS: RwLock<SmbStatus> = RwLock::new(SmbStatus::Unconfigured);
/// 进入扫描前的连接状态；停止或取消扫描时尽量恢复已连接状态。
static PREV_STATUS: RwLock<Option<SmbStatus>> = RwLock::new(None);

pub fn prefs() -> SmbPrefs {
    PREFS.read().map(|g| g.clone()).unwrap_or_default()
}

pub fn set_prefs(prefs: SmbPrefs) {
    let normalized = prefs.normalized();
    let same = PREFS.read().map(|g| *g == normalized).unwrap_or(false);
    if let Ok(mut guard) = PREFS.write() {
        *guard = normalized.clone();
    }
    if same {
        return;
    }
    if let Ok(mut status) = STATUS.write() {
        *status = if normalized.is_empty() {
            SmbStatus::Unconfigured
        } else {
            SmbStatus::Configured
        };
    }
    if let Ok(mut previous) = PREV_STATUS.write() {
        *previous = None;
    }
}

pub fn status() -> SmbStatus {
    STATUS.read().map(|g| g.clone()).unwrap_or_default()
}

pub fn mark_scanning() {
    let has_shares = PREFS.read().map(|g| !g.shares.is_empty()).unwrap_or(false);
    let current = status();
    if !matches!(current, SmbStatus::Scanning) {
        if let Ok(mut previous) = PREV_STATUS.write() {
            *previous = Some(current);
        }
    }
    if let Ok(mut status) = STATUS.write() {
        *status = if has_shares {
            SmbStatus::Scanning
        } else {
            SmbStatus::Unconfigured
        };
    }
}

/// 用户主动停止连接 / 扫描：有已连接状态则恢复，否则回到待扫描。
pub fn mark_stopped() {
    let has_shares = PREFS.read().map(|g| !g.shares.is_empty()).unwrap_or(false);
    let previous = PREV_STATUS.write().ok().and_then(|mut guard| guard.take());
    let next = match previous {
        Some(status @ SmbStatus::Ready { .. }) => status,
        _ if has_shares => SmbStatus::Configured,
        _ => SmbStatus::Unconfigured,
    };
    if let Ok(mut status) = STATUS.write() {
        *status = next;
    }
}

pub fn mark_ready(shares: usize, films: usize, failed: usize) {
    if let Ok(mut previous) = PREV_STATUS.write() {
        *previous = None;
    }
    if let Ok(mut status) = STATUS.write() {
        *status = SmbStatus::Ready {
            shares,
            films,
            failed,
        };
    }
}

pub fn mark_failed(message: impl Into<String>) {
    if let Ok(mut previous) = PREV_STATUS.write() {
        *previous = None;
    }
    if let Ok(mut status) = STATUS.write() {
        *status = SmbStatus::Failed {
            message: message.into(),
        };
    }
}

/// 恢复默认（测试清理 / 清空配置时使用）。
pub fn reset_runtime() {
    if let Ok(mut guard) = PREFS.write() {
        guard.shares.clear();
    }
    if let Ok(mut status) = STATUS.write() {
        *status = SmbStatus::Unconfigured;
    }
    if let Ok(mut previous) = PREV_STATUS.write() {
        *previous = None;
    }
}

/// 为新共享项生成未占用的 `share-N` id。
pub fn next_share_id(prefs: &SmbPrefs) -> String {
    for n in 1..=9999 {
        let candidate = format!("share-{n}");
        if !prefs.shares.iter().any(|share| share.id == candidate) {
            return candidate;
        }
    }
    format!("share-{}", std::process::id())
}

/// 凭据文件中的槽位名。
pub fn credential_slot(id: &str) -> String {
    format!("smb:{id}")
}

/// 写入共享密码；空密码视为访客并移除旧凭据。
pub fn save_password_to(config_dir: &Path, share_id: &str, password: &str) -> Result<(), String> {
    let slot = credential_slot(share_id);
    if password.is_empty() {
        jellyfin::remove_credential_slot_from(config_dir, &slot)
    } else {
        jellyfin::save_credential_slot_in(config_dir, &slot, password)
    }
}

pub fn load_password_from(config_dir: &Path, share_id: &str) -> Option<String> {
    jellyfin::load_credential_slot_from(config_dir, &credential_slot(share_id))
}

pub fn remove_password_from(config_dir: &Path, share_id: &str) -> Result<(), String> {
    jellyfin::remove_credential_slot_from(config_dir, &credential_slot(share_id))
}

/// 供影片类型字段使用的共享标记，用于片库按共享筛选。
pub fn genre_tag(display_name: &str) -> String {
    format!("SMB · {}", display_name.trim())
}

/// 把挂载后的本地路径还原为用户可读的 `smb://host/share/...` 地址；
/// 找不到对应共享时原样返回本地路径。
pub fn display_path(local_path: &str) -> String {
    let unified = local_path.replace('\\', "/");
    for share in prefs().shares {
        let host = share.host.trim().trim_matches('/');
        let share_name = share.share.trim().trim_matches('/');
        let base = format!("//{host}/{share_name}/");
        if let Some(rest) = unified.strip_prefix(&base) {
            return format!("smb://{host}/{share_name}/{rest}");
        }
        let marker = format!(
            "smb-mounts/{}/",
            crate::media::smb::sanitize_share_id(&share.id)
        );
        if let Some(index) = unified.find(&marker) {
            let rest = &unified[index + marker.len()..];
            if share_name.is_empty() {
                // 留空共享名时按自动发现的共享名逐项挂载：`<mount>/<share>/<subpath>/...`。
                let (discovered, remainder) = rest.split_once('/').unwrap_or((rest, ""));
                let mut out = format!("smb://{host}/{discovered}/");
                out.push_str(remainder);
                return out;
            }
            let mut out = format!("smb://{host}/{share_name}/");
            let sub = share.path.trim_matches('/');
            if !sub.is_empty() {
                out.push_str(sub);
                out.push('/');
            }
            out.push_str(rest);
            return out;
        }
    }
    local_path.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(id: &str, host: &str, name: &str) -> SmbShare {
        SmbShare {
            id: id.to_owned(),
            name: name.to_owned(),
            host: host.to_owned(),
            share: "video".to_owned(),
            path: String::new(),
            username: String::new(),
        }
    }

    #[test]
    fn normalize_subpath_rejects_traversal_and_unifies_separators() {
        assert_eq!(normalize_subpath(r"\电影\2026\ ").unwrap(), "电影/2026");
        assert!(normalize_subpath("../secret").is_err());
        assert!(normalize_subpath("a/../../b").is_err());
    }

    #[test]
    fn prefs_drop_invalid_and_duplicate_ids() {
        let mut bad = share("bad", "", "");
        bad.host.clear();
        let prefs = SmbPrefs {
            shares: vec![
                share("share-1", "nas.local", "客厅 NAS"),
                bad,
                share("share-1", "other.local", "重复"),
                SmbShare {
                    path: " /movies/ ".to_owned(),
                    ..share("share-2", "192.168.1.20", "")
                },
            ],
        }
        .normalized();
        assert_eq!(prefs.shares.len(), 2);
        assert_eq!(prefs.share("share-1").unwrap().name, "客厅 NAS");
        assert_eq!(prefs.share("share-2").unwrap().name, "192.168.1.20/video");
        assert_eq!(prefs.share("share-2").unwrap().path, "movies");
    }

    #[test]
    fn share_name_may_be_empty_for_auto_discovery() {
        let auto = SmbShare {
            id: "share-1".to_owned(),
            name: String::new(),
            host: "192.168.1.40".to_owned(),
            share: "  ".to_owned(),
            path: " movies ".to_owned(),
            username: String::new(),
        }
        .validated()
        .unwrap();
        assert_eq!(auto.share, "");
        assert_eq!(auto.display_name(), "192.168.1.40");
        assert_eq!(auto.endpoint(), "192.168.1.40/*/movies");
        assert_eq!(auto.path, "movies");
    }

    #[test]
    fn next_share_id_skips_used_slots() {
        let prefs = SmbPrefs {
            shares: vec![share("share-1", "a", "A"), share("share-2", "b", "B")],
        };
        assert_eq!(next_share_id(&prefs), "share-3");
    }
}
