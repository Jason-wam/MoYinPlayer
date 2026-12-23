//! SMB / 局域网共享来源模型：多个共享项的非敏感配置、运行状态与凭据槽位。
//!
//! 密码独立保存在 `credentials.json` 的 `smb:<share-id>` 槽位（0600），
//! `state.json` 只保存名称、主机、共享名、子目录与用户名。

use std::path::Path;
use std::sync::RwLock;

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
    /// 展示名称：用户未命名时使用 `host/share`。
    pub fn display_name(&self) -> String {
        let name = self.name.trim();
        if !name.is_empty() {
            return name.to_owned();
        }
        format!("{}/{}", self.host.trim(), self.share.trim())
    }

    /// 列表里的地址摘要：`host/share[/subpath]`。
    pub fn endpoint(&self) -> String {
        let mut out = format!(
            "{}/{}",
            self.host.trim().trim_matches('/'),
            self.share.trim().trim_matches('/')
        );
        let path = self.path.trim().trim_matches('/');
        if !path.is_empty() {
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
        if share.is_empty() {
            return Err("请填写共享名（SMB 共享文件夹名称）".to_owned());
        }
        if share
            .chars()
            .any(|ch| ch == '/' || ch == '\\' || ch.is_control())
        {
            return Err("共享名不能包含斜杠或控制字符".to_owned());
        }
        let path = normalize_subpath(&self.path)?;
        let name = self.name.trim();
        let name = if name.is_empty() {
            format!("{host}/{share}")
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

static PREFS: RwLock<SmbPrefs> = RwLock::new(SmbPrefs { shares: Vec::new() });
static STATUS: RwLock<SmbStatus> = RwLock::new(SmbStatus::Unconfigured);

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
}

pub fn status() -> SmbStatus {
    STATUS.read().map(|g| g.clone()).unwrap_or_default()
}

pub fn mark_scanning() {
    let has_shares = PREFS.read().map(|g| !g.shares.is_empty()).unwrap_or(false);
    if let Ok(mut status) = STATUS.write() {
        *status = if has_shares {
            SmbStatus::Scanning
        } else {
            SmbStatus::Unconfigured
        };
    }
}

pub fn mark_ready(shares: usize, films: usize, failed: usize) {
    if let Ok(mut status) = STATUS.write() {
        *status = SmbStatus::Ready {
            shares,
            films,
            failed,
        };
    }
}

pub fn mark_failed(message: impl Into<String>) {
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
            let mut out = format!("smb://{host}/{share_name}/");
            let sub = share.path.trim_matches('/');
            if !sub.is_empty() {
                out.push_str(sub);
                out.push('/');
            }
            out.push_str(&unified[index + marker.len()..]);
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
    fn next_share_id_skips_used_slots() {
        let prefs = SmbPrefs {
            shares: vec![share("share-1", "a", "A"), share("share-2", "b", "B")],
        };
        assert_eq!(next_share_id(&prefs), "share-3");
    }
}
