//! 本地片库的导航分类、搜索过滤规则与搜索 Overlay 的状态模型。

use super::film::{self, Film};
use super::jellyfin::{self, LibraryNode, LibraryNodeKind};
use super::plugin;

/// 参考稿题头里的 mock 片库总量（`N / 24 · 本机片库`）。
pub const LIBRARY_TOTAL: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryCategory {
    Now,
    All,
    Watch,
    History,
}

impl LibraryCategory {
    pub const ALL: [Self; 4] = [Self::Now, Self::All, Self::Watch, Self::History];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Now => "正在放映",
            Self::All => "全部影片",
            Self::Watch => "待看清单",
            Self::History => "播放记录",
        }
    }

    pub const fn overlay_title(self) -> &'static str {
        match self {
            Self::Now => "正在放映",
            Self::All => "全部影片",
            Self::Watch => "待看清单",
            Self::History => "播放记录",
        }
    }
}

/// 当前片库总量：演示片库沿用参考稿的 24，真实片库为实际扫描到的视频数。
pub fn total_count() -> usize {
    if film::active_source().is_local() {
        if film::using_real_library() {
            film::library().len()
        } else {
            LIBRARY_TOTAL
        }
    } else {
        film::library().len()
    }
}

/// 分类下的影片；“正在放映”包含所有本地影片（队列顺序即片库顺序）。
pub fn films_in(category: LibraryCategory) -> Vec<&'static Film> {
    match category {
        LibraryCategory::Now | LibraryCategory::All => film::library().iter().collect(),
        LibraryCategory::Watch => film::library().iter().filter(|f| f.want).collect(),
        LibraryCategory::History => film::library().iter().filter(|f| f.progress > 0).collect(),
    }
}

pub fn count(category: LibraryCategory) -> usize {
    films_in(category).len()
}

/// 片名、英文名、导演、文件名、类型任一包含查询词（不区分大小写）。
pub fn search(category: LibraryCategory, query: &str) -> Vec<&'static Film> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return films_in(category);
    }
    films_in(category)
        .into_iter()
        .filter(|film| {
            [film.cn, film.en, film.director, film.file, film.genre]
                .iter()
                .any(|field| field.to_lowercase().contains(&needle))
        })
        .collect()
}

/// 片库列表里的影片在当前运行期片库中的下标（用于提交 `SelectFilm` / `PlayLibraryFilm`）。
pub fn index_of(film: &Film) -> Option<usize> {
    film::library().iter().position(|item| item.id == film.id)
}

/// 当前活动媒体服务器来源（Jellyfin / Emby）的媒体树；非服务器来源返回 None。
fn active_server_tree() -> Option<std::sync::Arc<jellyfin::LibraryTree>> {
    let kind = plugin::active().server_kind()?;
    jellyfin::library_tree_for(kind)
}

/// Overlay 结果列表中的一行：Jellyfin 浏览时可以是文件夹/媒体库，其余情况是影片。
#[derive(Clone, Debug)]
pub enum LibraryEntry {
    Film(&'static Film),
    Folder {
        id: String,
        name: String,
        kind: LibraryNodeKind,
        count: usize,
        loaded: bool,
    },
}

impl LibraryEntry {
    pub fn film(&self) -> Option<&'static Film> {
        match self {
            Self::Film(film) => Some(*film),
            Self::Folder { .. } => None,
        }
    }

    pub fn is_folder(&self) -> bool {
        matches!(self, Self::Folder { .. })
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Film(film) => film.cn,
            Self::Folder { name, .. } => name,
        }
    }
}

fn children_for_path<'a>(tree: &'a jellyfin::LibraryTree, path: &[String]) -> &'a [LibraryNode] {
    let mut children: &[LibraryNode] = &tree.roots;
    for id in path {
        let Some(node) = children.iter().find(|node| &node.id == id) else {
            return &tree.roots;
        };
        children = &node.children;
    }
    children
}

fn node_for_path<'a>(tree: &'a jellyfin::LibraryTree, path: &[String]) -> Option<&'a LibraryNode> {
    let mut children: &[LibraryNode] = &tree.roots;
    let mut found = None;
    for id in path {
        let node = children.iter().find(|node| &node.id == id)?;
        found = Some(node);
        children = &node.children;
    }
    found
}

/// 片库搜索与导航 Overlay 的状态（模态，打开时覆盖整个主界面）。
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryOverlay {
    pub open: bool,
    pub category: LibraryCategory,
    /// 题头标题：左栏入口用分类名，搜索条 / ⌘K 用「搜索本地片库」。
    pub title: &'static str,
    pub query: String,
    /// 当前选中行（键盘 ↑/↓ 驱动；结果变化时回到第一行）。
    pub selected: usize,
    /// 结果列表的纵向滚动偏移（像素）。
    pub scroll: f32,
    /// 打开后首帧需要把键盘焦点交给搜索框。
    pub needs_focus: bool,
    /// 键盘移动了选中行，下一帧需要把该行滚入可视区域。
    pub reveal: bool,
    /// Jellyfin 文件夹浏览路径（从根到当前节点的节点 ID）；空表示媒体库分类根。
    pub jellyfin_path: Vec<String>,
}

impl Default for LibraryOverlay {
    fn default() -> Self {
        Self {
            open: false,
            category: LibraryCategory::All,
            title: LibraryCategory::All.overlay_title(),
            query: String::new(),
            selected: 0,
            scroll: 0.0,
            needs_focus: false,
            reveal: false,
            jellyfin_path: Vec::new(),
        }
    }
}

impl LibraryOverlay {
    /// 当前分类与查询词下的结果（顺序与 `FILMS` 一致）。
    pub fn results(&self) -> Vec<&'static Film> {
        search(self.category, &self.query)
    }

    /// 打开 Overlay：清空搜索词与滚动、聚焦第一行。
    pub fn open(&mut self, category: LibraryCategory, title: &'static str) {
        self.open = true;
        self.category = category;
        self.title = title;
        self.query.clear();
        self.selected = 0;
        self.scroll = 0.0;
        self.needs_focus = true;
        self.reveal = false;
        self.jellyfin_path.clear();
    }

    /// 关闭 Overlay 并清空本次输入（下次打开回到干净状态）。
    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected = 0;
        self.scroll = 0.0;
        self.needs_focus = false;
        self.reveal = false;
        self.jellyfin_path.clear();
    }

    /// 查询词变化：回到第一行并滚回顶部。
    pub fn set_query(&mut self, query: String) {
        if self.query == query {
            return;
        }
        self.query = query;
        self.selected = 0;
        self.scroll = 0.0;
        self.reveal = false;
    }

    /// 键盘 ↑/↓ 移动选中行（夹在结果范围内；无结果时保持 0）。
    pub fn move_selection(&mut self, delta: i32, result_count: usize) {
        if result_count == 0 {
            self.selected = 0;
            return;
        }
        let last = result_count - 1;
        let next = (self.selected.min(last) as i32 + delta).clamp(0, last as i32) as usize;
        self.selected = next;
        self.reveal = true;
    }

    /// 当前是否处于媒体服务器（Jellyfin / Emby）媒体库/文件夹浏览（未输入搜索词且已有媒体树）。
    pub fn jellyfin_browsing(&self) -> bool {
        if !self.query.trim().is_empty() || plugin::active().server_kind().is_none() {
            return false;
        }
        active_server_tree().is_some_and(|tree| !tree.is_empty())
    }

    /// 当前列表行：Jellyfin 浏览模式展示当前文件夹的子节点，其余模式展示搜索结果。
    pub fn entries(&self) -> Vec<LibraryEntry> {
        if self.jellyfin_browsing() {
            let Some(tree) = active_server_tree() else {
                return Vec::new();
            };
            let children = children_for_path(&tree, &self.jellyfin_path);
            let films = film::library();
            let mut entries = Vec::with_capacity(children.len());
            for node in children {
                if node.kind == LibraryNodeKind::Film {
                    if let Some(film_id) = node.film_id.as_deref() {
                        if let Some(film) = films.iter().find(|film| film.id == film_id) {
                            entries.push(LibraryEntry::Film(film));
                        }
                    }
                } else {
                    entries.push(LibraryEntry::Folder {
                        id: node.id.clone(),
                        name: node.name.clone(),
                        kind: node.kind,
                        count: node.count,
                        loaded: node.loaded,
                    });
                }
            }
            return entries;
        }
        self.results().into_iter().map(LibraryEntry::Film).collect()
    }

    /// 当前文件夹/根的面包屑：第一项是根「我的媒体」，随后每项附带对应路径。
    pub fn breadcrumb(&self) -> Vec<(Vec<String>, String)> {
        let mut path: Vec<(Vec<String>, String)> = vec![(Vec::new(), "我的媒体".to_owned())];
        let Some(tree) = active_server_tree() else {
            return path;
        };
        let mut children: &[LibraryNode] = &tree.roots;
        let mut ids: Vec<String> = Vec::new();
        for id in &self.jellyfin_path {
            let Some(node) = children.iter().find(|node| &node.id == id) else {
                break;
            };
            ids.push(node.id.clone());
            path.push((ids.clone(), node.name.clone()));
            children = &node.children;
        }
        path
    }

    /// 当前 Jellyfin 浏览位置是否尚未加载（用于显示「正在加载…」而非空文件夹）。
    pub fn jellyfin_current_unloaded(&self) -> bool {
        if !self.jellyfin_browsing() {
            return false;
        }
        let Some(tree) = active_server_tree() else {
            return false;
        };
        let Some(current) = node_for_path(&tree, &self.jellyfin_path) else {
            return false;
        };
        !current.loaded
    }

    /// Jellyfin 浏览时题头右侧摘要：完全加载时 `N 项 · M 部影片`，按需加载时显示加载状态。
    pub fn browse_summary(&self) -> Option<String> {
        if !self.jellyfin_browsing() {
            return None;
        }
        let tree = active_server_tree()?;
        let children = children_for_path(&tree, &self.jellyfin_path);
        let entries = children.len();
        let pending = children
            .iter()
            .any(|child| child.kind != LibraryNodeKind::Film && !child.loaded);
        if self.jellyfin_path.is_empty() {
            let films = tree.film_total();
            if tree.roots.iter().any(|root| !root.loaded) {
                return Some(format!("{entries} 个媒体库 · 按需加载"));
            }
            return Some(format!("{entries} 项 · {films} 部影片"));
        }
        let node = node_for_path(&tree, &self.jellyfin_path);
        if pending {
            return Some(format!("{entries} 项 · 按需加载"));
        }
        let films = node.map(|node| node.count).unwrap_or(0);
        Some(format!("{entries} 项 · {films} 部影片"))
    }

    /// 进入某个文件夹/剧集/合集。
    pub fn navigate_into(&mut self, id: String) {
        self.jellyfin_path.push(id);
        self.query.clear();
        self.selected = 0;
        self.scroll = 0.0;
        self.reveal = false;
    }

    /// 跳到面包屑指定路径（空路径回到媒体库根）。
    pub fn set_path(&mut self, path: Vec<String>) {
        if self.jellyfin_path == path && self.query.is_empty() {
            return;
        }
        self.jellyfin_path = path;
        self.query.clear();
        self.selected = 0;
        self.scroll = 0.0;
        self.reveal = false;
    }

    /// 当前分类 / 搜索命中的题头计数文案（参考稿：`N / 24 · 本机片库`）。
    pub fn count_label(&self, shown: usize) -> String {
        let source = plugin::active();
        let label = if source.is_local() && film::using_remote_library() {
            "网络串流"
        } else {
            source.library_label()
        };
        format!("{shown} / {} · {}", total_count(), label)
    }
}
