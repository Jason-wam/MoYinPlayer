//! 本地片库的导航分类、搜索过滤规则与搜索 Overlay 的状态模型。

use super::bilibili;
use super::douyin as douyin_model;
use super::film::{self, Film};
use super::jellyfin::{self, LibraryNode, LibraryNodeKind};
use super::plugin;
use super::smb;
use crate::media::bilibili::{BiliBrowsePage, BiliFeedRequest, BiliHistoryCursor, CATEGORIES};
use crate::media::douyin::{DouyinBrowsePage, DouyinFeedRequest};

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

/// Bilibili 片库 Overlay 顶部标签。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiliTab {
    Home,
    Categories,
    History,
    Library,
}

impl BiliTab {
    pub const ALL: [Self; 4] = [Self::Home, Self::Categories, Self::History, Self::Library];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Home => "推荐",
            Self::Categories => "分类",
            Self::History => "历史",
            Self::Library => "片库",
        }
    }
}

/// 一条 Bilibili 浏览结果（保留观看进度用于历史续播）。
#[derive(Clone, Debug)]
pub struct BiliBrowseItem {
    pub film: &'static Film,
    pub progress: u32,
}

impl PartialEq for BiliBrowseItem {
    fn eq(&self, other: &Self) -> bool {
        self.film.id == other.film.id && self.progress == other.progress
    }
}

/// 单个 Bilibili 浏览列表的分页与加载状态。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BiliListState {
    pub items: Vec<BiliBrowseItem>,
    pub page: u32,
    pub has_more: bool,
    pub loaded_once: bool,
    pub loading: bool,
    pub loading_more: bool,
    pub error: Option<String>,
    pub next_cursor: Option<BiliHistoryCursor>,
}

impl BiliListState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn start(&mut self, append: bool) {
        self.error = None;
        if append {
            self.loading_more = true;
        } else {
            self.loading = true;
        }
    }

    fn finish_error(&mut self, message: String, _append: bool) {
        self.loading = false;
        self.loading_more = false;
        self.error = Some(message);
    }

    fn commit(
        &mut self,
        mut items: Vec<BiliBrowseItem>,
        page: u32,
        append: bool,
        has_more: bool,
        next_cursor: Option<BiliHistoryCursor>,
    ) {
        let mut added = 0usize;
        if append {
            for item in items.drain(..) {
                if !self
                    .items
                    .iter()
                    .any(|existing| existing.film.id == item.film.id)
                {
                    self.items.push(item);
                    added += 1;
                }
            }
        } else {
            self.items = items;
        }
        self.page = page;
        // 追加页没有带来任何新条目时停止翻页，避免接口忽略页码导致无限“加载更多”。
        self.has_more = has_more && (!append || added > 0);
        self.next_cursor = next_cursor;
        self.loaded_once = true;
        self.loading = false;
        self.loading_more = false;
        self.error = None;
    }
}

/// Bilibili 浏览页（推荐 / 分类 / 搜索 / 历史）状态。
#[derive(Clone, Debug, PartialEq)]
pub struct BiliBrowse {
    pub tab: BiliTab,
    pub home: BiliListState,
    pub selected_category: Option<(u32, String)>,
    pub category_list: BiliListState,
    pub search: BiliListState,
    pub search_keyword: String,
    pub history: BiliListState,
    pub load_more_requested: bool,
}

impl Default for BiliBrowse {
    fn default() -> Self {
        Self {
            tab: BiliTab::Home,
            home: BiliListState::default(),
            selected_category: None,
            category_list: BiliListState::default(),
            search: BiliListState::default(),
            search_keyword: String::new(),
            history: BiliListState::default(),
            load_more_requested: false,
        }
    }
}

impl BiliBrowse {
    pub fn reset_for_open(&mut self, category: LibraryCategory) {
        self.tab = match category {
            LibraryCategory::Watch => BiliTab::Library,
            LibraryCategory::History => BiliTab::History,
            LibraryCategory::Now | LibraryCategory::All => BiliTab::Home,
        };
        if category == LibraryCategory::History {
            self.history = BiliListState::default();
        }
        self.selected_category = None;
        self.load_more_requested = false;
    }

    /// 取消进行中的加载时清除 loading 标记，避免旧任务被丢弃后界面卡在加载中。
    pub fn cancel_loading(&mut self) {
        for section in [
            &mut self.home,
            &mut self.category_list,
            &mut self.search,
            &mut self.history,
        ] {
            section.loading = false;
            section.loading_more = false;
        }
    }

    pub fn set_tab(&mut self, tab: BiliTab) {
        self.tab = tab;
        self.selected_category = None;
        self.load_more_requested = false;
    }

    pub fn select_category(&mut self, rid: u32, name: String) {
        if self.selected_category.as_ref().map(|(r, _)| *r) != Some(rid) {
            self.category_list.reset();
        }
        self.selected_category = Some((rid, name));
        self.load_more_requested = false;
    }

    pub fn back_to_categories(&mut self) {
        self.selected_category = None;
        self.load_more_requested = false;
    }

    pub fn request_more(&mut self) {
        self.load_more_requested = true;
    }

    pub fn retry(&mut self) {
        if let Some(section) = self.active_section_mut() {
            section.error = None;
            section.loading = false;
            section.loading_more = false;
        }
        self.load_more_requested = false;
    }

    /// 当前（非搜索）标签对应的列表。
    fn active_section(&self) -> Option<&BiliListState> {
        match self.tab {
            BiliTab::Home => Some(&self.home),
            BiliTab::Categories => self.selected_category.as_ref().map(|_| &self.category_list),
            BiliTab::History => Some(&self.history),
            BiliTab::Library => None,
        }
    }

    fn active_section_mut(&mut self) -> Option<&mut BiliListState> {
        match self.tab {
            BiliTab::Home => Some(&mut self.home),
            BiliTab::Categories => self
                .selected_category
                .as_ref()
                .map(|_| &mut self.category_list),
            BiliTab::History => Some(&mut self.history),
            BiliTab::Library => None,
        }
    }

    pub fn is_loading(&self, query: &str) -> bool {
        if !query.trim().is_empty() {
            return self.search.loading || self.search.loading_more;
        }
        self.active_section()
            .is_some_and(|section| section.loading || section.loading_more)
    }

    /// 当前是否还有未满足的首次加载 / 加载更多请求。
    pub fn next_request(&self, query: &str) -> Option<(BiliFeedRequest, bool)> {
        let q = query.trim();
        if !q.is_empty() {
            if self.search_keyword != q {
                return Some((
                    BiliFeedRequest::Search {
                        keyword: q.to_owned(),
                        page: 1,
                    },
                    false,
                ));
            }
            return next_page_request(
                &self.search,
                self.load_more_requested,
                BiliFeedRequest::Search {
                    keyword: q.to_owned(),
                    page: self.search.page + 1,
                },
            );
        }
        match self.tab {
            BiliTab::Home => {
                if !self.home.loaded_once && !self.home.loading && self.home.error.is_none() {
                    return Some((BiliFeedRequest::Recommend { page: 1 }, false));
                }
                if self.load_more_requested {
                    return next_page_request(
                        &self.home,
                        true,
                        BiliFeedRequest::Recommend {
                            page: self.home.page + 1,
                        },
                    );
                }
                None
            }
            BiliTab::Categories => {
                let (rid, name) = self.selected_category.clone()?;
                if !self.category_list.loaded_once
                    && !self.category_list.loading
                    && self.category_list.error.is_none()
                {
                    return Some((BiliFeedRequest::Category { rid, name, page: 1 }, false));
                }
                if self.load_more_requested {
                    let page = self.category_list.page + 1;
                    return next_page_request(
                        &self.category_list,
                        true,
                        BiliFeedRequest::Category { rid, name, page },
                    );
                }
                None
            }
            BiliTab::History => {
                if !self.history.loaded_once
                    && !self.history.loading
                    && self.history.error.is_none()
                {
                    return Some((BiliFeedRequest::History { cursor: None }, false));
                }
                if self.load_more_requested {
                    let cursor = self.history.next_cursor.clone();
                    return next_page_request(
                        &self.history,
                        true,
                        BiliFeedRequest::History { cursor },
                    );
                }
                None
            }
            BiliTab::Library => None,
        }
    }

    pub fn mark_loading(&mut self, request: &BiliFeedRequest) {
        match request {
            BiliFeedRequest::Recommend { page } => {
                self.home.start(*page > 1);
            }
            BiliFeedRequest::Category { page, .. } => {
                self.category_list.start(*page > 1);
            }
            BiliFeedRequest::Search { keyword, page } => {
                if self.search_keyword != *keyword && *page == 1 {
                    self.search.reset();
                    self.search_keyword = keyword.clone();
                }
                self.search.start(*page > 1);
            }
            BiliFeedRequest::History { .. } => {
                let append = self.history.loaded_once;
                self.history.start(append);
            }
        }
        self.load_more_requested = false;
    }

    pub fn commit_page(&mut self, request: &BiliFeedRequest, result: &BiliBrowsePage) {
        let append = match request {
            BiliFeedRequest::Recommend { page } => *page > 1,
            BiliFeedRequest::Category { page, .. } => *page > 1,
            BiliFeedRequest::Search { page, .. } => *page > 1,
            BiliFeedRequest::History { cursor } => cursor.is_some() || self.history.loaded_once,
        };
        let items: Vec<BiliBrowseItem> = result
            .videos
            .iter()
            .map(|video| BiliBrowseItem {
                film: Box::leak(Box::new(bilibili::remote_to_film(video))),
                progress: video.progress,
            })
            .collect();
        match request {
            BiliFeedRequest::Recommend { page } => {
                self.home
                    .commit(items, *page, append, result.has_more, None);
            }
            BiliFeedRequest::Category { page, .. } => {
                self.category_list
                    .commit(items, *page, append, result.has_more, None);
            }
            BiliFeedRequest::Search { keyword, page } => {
                self.search_keyword = keyword.clone();
                self.search
                    .commit(items, *page, append, result.has_more, None);
            }
            BiliFeedRequest::History { .. } => {
                let page_num = if append { self.history.page + 1 } else { 1 };
                self.history.commit(
                    items,
                    page_num,
                    append,
                    result.has_more,
                    result.next_cursor.clone(),
                );
            }
        }
    }

    pub fn fail(&mut self, request: &BiliFeedRequest, message: String) {
        let append = match request {
            BiliFeedRequest::Recommend { page } => *page > 1,
            BiliFeedRequest::Category { page, .. } => *page > 1,
            BiliFeedRequest::Search { page, .. } => *page > 1,
            BiliFeedRequest::History { cursor } => cursor.is_some() || self.history.loaded_once,
        };
        match request {
            BiliFeedRequest::Recommend { .. } => self.home.finish_error(message, append),
            BiliFeedRequest::Category { .. } => self.category_list.finish_error(message, append),
            BiliFeedRequest::Search { .. } => self.search.finish_error(message, append),
            BiliFeedRequest::History { .. } => self.history.finish_error(message, append),
        }
    }
}

impl BiliBrowse {
    /// 当前浏览列表里可见的影片（按界面展示顺序；无分页的片库标签返回空）。
    pub fn current_films(&self, query: &str) -> Vec<Film> {
        let q = query.trim();
        if !q.is_empty() {
            return self.search.items.iter().map(|item| *item.film).collect();
        }
        let section = match self.tab {
            BiliTab::Home => &self.home,
            BiliTab::Categories => {
                if self.selected_category.is_none() {
                    return Vec::new();
                }
                &self.category_list
            }
            BiliTab::History => &self.history,
            BiliTab::Library => return Vec::new(),
        };
        section.items.iter().map(|item| *item.film).collect()
    }
}

fn next_page_request(
    section: &BiliListState,
    requested: bool,
    request: BiliFeedRequest,
) -> Option<(BiliFeedRequest, bool)> {
    if !requested
        || !section.has_more
        || section.loading
        || section.loading_more
        || section.error.is_some()
    {
        return None;
    }
    Some((request, true))
}

impl DouyinBrowse {
    /// 当前浏览列表里可见的影片（搜索优先，否则取当前标签列表）。
    pub fn current_films(&self, query: &str) -> Vec<Film> {
        if !query.trim().is_empty() {
            return self.search.items.iter().map(|item| *item.film).collect();
        }
        let section = match self.tab {
            DouyinTab::Home => &self.home,
            DouyinTab::History => &self.history,
            DouyinTab::Collection => &self.collection,
        };
        section.items.iter().map(|item| *item.film).collect()
    }
}

fn douyin_next_page_request(
    section: &DouyinListState,
    requested: bool,
    request: DouyinFeedRequest,
) -> Option<(DouyinFeedRequest, bool)> {
    if !requested
        || !section.has_more
        || section.loading
        || section.loading_more
        || section.error.is_some()
    {
        return None;
    }
    Some((request, true))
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
    BiliCategory {
        rid: u32,
        name: String,
    },
    BiliMore,
    BiliStatus {
        text: String,
        retry: bool,
    },
}

impl LibraryEntry {
    pub fn film(&self) -> Option<&'static Film> {
        match self {
            Self::Film(film) => Some(*film),
            _ => None,
        }
    }

    pub fn is_folder(&self) -> bool {
        matches!(self, Self::Folder { .. })
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Film(film) => film.cn,
            Self::Folder { name, .. } => name,
            Self::BiliCategory { name, .. } => name,
            Self::BiliMore => "加载更多",
            Self::BiliStatus { text, .. } => text,
        }
    }
}

/// 片库浏览器左侧导航条目（媒体库分类与当前展开的目录层级）。
#[derive(Clone, Debug, PartialEq)]
pub struct LibrarySidebarItem {
    pub path: Vec<String>,
    pub name: String,
    pub kind: LibraryNodeKind,
    pub count: usize,
    pub depth: usize,
    pub active: bool,
    pub loaded: bool,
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

fn collect_sidebar_items(
    nodes: &[LibraryNode],
    prefix: &[String],
    active_path: &[String],
    depth: usize,
    out: &mut Vec<LibrarySidebarItem>,
) {
    for node in nodes {
        if node.kind == LibraryNodeKind::Film {
            continue;
        }
        let mut path = prefix.to_vec();
        path.push(node.id.clone());
        let on_path = active_path.starts_with(&path);
        out.push(LibrarySidebarItem {
            path: path.clone(),
            name: node.name.clone(),
            kind: node.kind,
            count: node.count,
            depth,
            active: active_path == path.as_slice(),
            loaded: node.loaded,
        });
        if on_path && path.len() < active_path.len() {
            collect_sidebar_items(&node.children, &path, active_path, depth + 1, out);
        }
    }
}

/// 抖音片库 Overlay 顶部标签。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DouyinTab {
    Home,
    History,
    Collection,
}

impl DouyinTab {
    pub const ALL: [Self; 3] = [Self::Home, Self::History, Self::Collection];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Home => "推荐",
            Self::History => "历史",
            Self::Collection => "收藏",
        }
    }
}

/// 一条抖音浏览结果（保留观看进度用于历史续播）。
#[derive(Clone, Debug)]
pub struct DouyinBrowseItem {
    pub film: &'static Film,
    pub progress: u32,
}

impl PartialEq for DouyinBrowseItem {
    fn eq(&self, other: &Self) -> bool {
        self.film.id == other.film.id && self.progress == other.progress
    }
}

/// 单个抖音浏览列表的分页与加载状态。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DouyinListState {
    pub items: Vec<DouyinBrowseItem>,
    pub page: u32,
    pub has_more: bool,
    pub loaded_once: bool,
    pub loading: bool,
    pub loading_more: bool,
    pub error: Option<String>,
    pub next_cursor: Option<String>,
}

impl DouyinListState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn start(&mut self, append: bool) {
        self.error = None;
        if append {
            self.loading_more = true;
        } else {
            self.loading = true;
        }
    }

    fn finish_error(&mut self, message: String) {
        self.loading = false;
        self.loading_more = false;
        self.error = Some(message);
    }

    fn commit(
        &mut self,
        mut items: Vec<DouyinBrowseItem>,
        page: u32,
        append: bool,
        has_more: bool,
        next_cursor: Option<String>,
    ) {
        let mut added = 0usize;
        if append {
            for item in items.drain(..) {
                if !self
                    .items
                    .iter()
                    .any(|existing| existing.film.id == item.film.id)
                {
                    self.items.push(item);
                    added += 1;
                }
            }
        } else {
            self.items = items;
        }
        self.page = page;
        self.has_more = has_more && (!append || added > 0);
        self.next_cursor = next_cursor;
        self.loaded_once = true;
        self.loading = false;
        self.loading_more = false;
        self.error = None;
    }
}

/// 抖音浏览页（推荐 / 历史 / 收藏 / 全站搜索）状态。
#[derive(Clone, Debug, PartialEq)]
pub struct DouyinBrowse {
    pub tab: DouyinTab,
    pub home: DouyinListState,
    pub search: DouyinListState,
    pub search_keyword: String,
    pub history: DouyinListState,
    pub collection: DouyinListState,
    pub load_more_requested: bool,
}

impl Default for DouyinBrowse {
    fn default() -> Self {
        Self {
            tab: DouyinTab::Home,
            home: DouyinListState::default(),
            search: DouyinListState::default(),
            search_keyword: String::new(),
            history: DouyinListState::default(),
            collection: DouyinListState::default(),
            load_more_requested: false,
        }
    }
}

impl DouyinBrowse {
    pub fn reset_for_open(&mut self, category: LibraryCategory) {
        self.tab = match category {
            LibraryCategory::Watch => DouyinTab::Collection,
            LibraryCategory::History => DouyinTab::History,
            LibraryCategory::Now | LibraryCategory::All => DouyinTab::Home,
        };
        if category == LibraryCategory::History {
            self.history = DouyinListState::default();
        }
        if category == LibraryCategory::Watch {
            self.collection = DouyinListState::default();
        }
        self.load_more_requested = false;
    }

    pub fn cancel_loading(&mut self) {
        for section in [
            &mut self.home,
            &mut self.search,
            &mut self.history,
            &mut self.collection,
        ] {
            section.loading = false;
            section.loading_more = false;
        }
    }

    pub fn set_tab(&mut self, tab: DouyinTab) {
        self.tab = tab;
        self.load_more_requested = false;
    }

    pub fn request_more(&mut self) {
        self.load_more_requested = true;
    }

    pub fn retry(&mut self) {
        if let Some(section) = self.active_section_mut() {
            section.error = None;
            section.loading = false;
            section.loading_more = false;
        }
        self.load_more_requested = false;
    }

    fn active_section(&self) -> Option<&DouyinListState> {
        match self.tab {
            DouyinTab::Home => Some(&self.home),
            DouyinTab::History => Some(&self.history),
            DouyinTab::Collection => Some(&self.collection),
        }
    }

    fn active_section_mut(&mut self) -> Option<&mut DouyinListState> {
        match self.tab {
            DouyinTab::Home => Some(&mut self.home),
            DouyinTab::History => Some(&mut self.history),
            DouyinTab::Collection => Some(&mut self.collection),
        }
    }

    pub fn is_loading(&self, query: &str) -> bool {
        if !query.trim().is_empty() {
            return self.search.loading || self.search.loading_more;
        }
        self.active_section()
            .is_some_and(|section| section.loading || section.loading_more)
    }

    pub fn next_request(&self, query: &str) -> Option<(DouyinFeedRequest, bool)> {
        let q = query.trim();
        if !q.is_empty() {
            if self.search_keyword != q {
                return Some((
                    DouyinFeedRequest::Search {
                        keyword: q.to_owned(),
                        offset: 0,
                    },
                    false,
                ));
            }
            if !self.search.loading && self.load_more_requested {
                let offset = self
                    .search
                    .next_cursor
                    .as_deref()
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or_else(|| self.search.page.saturating_mul(10));
                return douyin_next_page_request(
                    &self.search,
                    true,
                    DouyinFeedRequest::Search {
                        keyword: q.to_owned(),
                        offset,
                    },
                );
            }
            return None;
        }
        match self.tab {
            DouyinTab::Home => {
                if !self.home.loaded_once && !self.home.loading && self.home.error.is_none() {
                    return Some((DouyinFeedRequest::Recommend { page: 1 }, false));
                }
                if self.load_more_requested && !self.home.loading {
                    // 推荐接口单次请求内部会连续翻多页，下一页游标以服务端结果为准。
                    let page = self
                        .home
                        .next_cursor
                        .as_deref()
                        .and_then(|value| value.parse::<u32>().ok())
                        .unwrap_or(self.home.page + 1);
                    return douyin_next_page_request(
                        &self.home,
                        true,
                        DouyinFeedRequest::Recommend { page },
                    );
                }
                None
            }
            DouyinTab::History => {
                if !self.history.loaded_once
                    && !self.history.loading
                    && self.history.error.is_none()
                {
                    return Some((DouyinFeedRequest::History { max_cursor: 0 }, false));
                }
                if self.load_more_requested && !self.history.loading {
                    let max_cursor = self
                        .history
                        .next_cursor
                        .as_deref()
                        .and_then(|value| value.parse::<u64>().ok())
                        .unwrap_or(0);
                    return douyin_next_page_request(
                        &self.history,
                        true,
                        DouyinFeedRequest::History { max_cursor },
                    );
                }
                None
            }
            DouyinTab::Collection => {
                if !self.collection.loaded_once
                    && !self.collection.loading
                    && self.collection.error.is_none()
                {
                    return Some((DouyinFeedRequest::Collection { cursor: 0 }, false));
                }
                if self.load_more_requested && !self.collection.loading {
                    let cursor = self
                        .collection
                        .next_cursor
                        .as_deref()
                        .and_then(|value| value.parse::<u64>().ok())
                        .unwrap_or(0);
                    return douyin_next_page_request(
                        &self.collection,
                        true,
                        DouyinFeedRequest::Collection { cursor },
                    );
                }
                None
            }
        }
    }

    pub fn mark_loading(&mut self, request: &DouyinFeedRequest) {
        match request {
            DouyinFeedRequest::Recommend { page } => self.home.start(*page > 1),
            DouyinFeedRequest::Search { keyword, offset } => {
                if self.search_keyword != *keyword && *offset == 0 {
                    self.search.reset();
                    self.search_keyword = keyword.clone();
                }
                self.search.start(*offset > 0);
            }
            DouyinFeedRequest::History { .. } => {
                let append = self.history.loaded_once;
                self.history.start(append);
            }
            DouyinFeedRequest::Collection { .. } => {
                let append = self.collection.loaded_once;
                self.collection.start(append);
            }
        }
        self.load_more_requested = false;
    }

    pub fn commit_page(&mut self, request: &DouyinFeedRequest, result: &DouyinBrowsePage) {
        let items: Vec<DouyinBrowseItem> = result
            .videos
            .iter()
            .map(|video| DouyinBrowseItem {
                film: Box::leak(Box::new(douyin_model::remote_to_film(video))),
                progress: video.progress,
            })
            .collect();
        match request {
            DouyinFeedRequest::Recommend { page } => {
                let append = *page > 1;
                self.home.commit(
                    items,
                    *page,
                    append,
                    result.has_more,
                    result.next_cursor.clone(),
                );
            }
            DouyinFeedRequest::Search { keyword, offset } => {
                let append = *offset > 0;
                let page_num = if append { self.search.page + 1 } else { 1 };
                if self.search_keyword != *keyword {
                    self.search.reset();
                    self.search_keyword = keyword.clone();
                }
                self.search.commit(
                    items,
                    page_num,
                    append,
                    result.has_more,
                    result.next_cursor.clone(),
                );
            }
            DouyinFeedRequest::History { .. } => {
                let append = self.history.loaded_once;
                let page_num = if append { self.history.page + 1 } else { 1 };
                self.history.commit(
                    items,
                    page_num,
                    append,
                    result.has_more,
                    result.next_cursor.clone(),
                );
            }
            DouyinFeedRequest::Collection { .. } => {
                let append = self.collection.loaded_once;
                let page_num = if append { self.collection.page + 1 } else { 1 };
                self.collection.commit(
                    items,
                    page_num,
                    append,
                    result.has_more,
                    result.next_cursor.clone(),
                );
            }
        }
    }

    pub fn fail(&mut self, request: &DouyinFeedRequest, message: String) {
        match request {
            DouyinFeedRequest::Recommend { .. } => self.home.finish_error(message),
            DouyinFeedRequest::Search { .. } => self.search.finish_error(message),
            DouyinFeedRequest::History { .. } => self.history.finish_error(message),
            DouyinFeedRequest::Collection { .. } => self.collection.finish_error(message),
        }
    }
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
    /// Bilibili 浏览页状态（首页推荐 / 分类 / 搜索 / 历史 / 个人片库）。
    pub bili: BiliBrowse,
    /// 抖音浏览页状态（推荐 / 历史 / 收藏 / 搜索）。
    pub douyin: DouyinBrowse,
    /// SMB 片库中当前的共享筛选（`None` 表示全部共享）。
    pub smb_share: Option<String>,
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
            bili: BiliBrowse::default(),
            douyin: DouyinBrowse::default(),
            smb_share: None,
        }
    }
}

impl LibraryOverlay {
    /// 当前分类与查询词下的结果（顺序与 `FILMS` 一致）。
    pub fn results(&self) -> Vec<&'static Film> {
        let mut films = search(self.category, &self.query);
        if self.smb_mode() {
            if let Some(share) = self.smb_share.as_deref() {
                let tag = smb::genre_tag(share);
                films.retain(|film| film.genre == tag);
            }
        }
        films
    }

    /// 当前来源是否为 SMB / 局域网共享。
    pub fn smb_mode(&self) -> bool {
        plugin::active() == plugin::SourceId::Smb
    }

    /// SMB 共享筛选行：配置里的共享 + 当前片库中出现的共享标记，附带各自影片数。
    pub fn smb_shares(&self) -> Vec<(String, usize)> {
        let films = film::library();
        let mut names: Vec<String> = smb::prefs()
            .shares
            .iter()
            .map(|share| share.display_name())
            .collect();
        for film in films {
            if let Some(name) = film.genre.strip_prefix("SMB · ") {
                let name = name.trim();
                if !name.is_empty() && !names.iter().any(|item| item == name) {
                    names.push(name.to_owned());
                }
            }
        }
        names
            .into_iter()
            .map(|name| {
                let count = films
                    .iter()
                    .filter(|film| film.genre == smb::genre_tag(&name))
                    .count();
                (name, count)
            })
            .collect()
    }

    /// 切换 SMB 共享筛选并回到结果顶部。
    pub fn set_smb_share(&mut self, share: Option<String>) {
        self.smb_share = share
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        self.query.clear();
        self.selected = 0;
        self.scroll = 0.0;
        self.reveal = false;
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
        self.smb_share = None;
        if plugin::active() == plugin::SourceId::Bilibili {
            self.bili.reset_for_open(category);
        } else if plugin::active() == plugin::SourceId::Douyin {
            self.douyin.reset_for_open(category);
        }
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
        self.smb_share = None;
        self.bili.back_to_categories();
        self.douyin.cancel_loading();
    }

    /// 在片库浏览器左侧切换本地片库分类。
    pub fn set_category(&mut self, category: LibraryCategory) {
        self.category = category;
        self.title = category.overlay_title();
        self.query.clear();
        self.selected = 0;
        self.scroll = 0.0;
        self.reveal = false;
    }

    /// 选中某张卡片（不立即播放），用于更新详情面板。
    pub fn select(&mut self, index: usize, result_count: usize) {
        if result_count == 0 {
            self.selected = 0;
            return;
        }
        self.selected = index.min(result_count - 1);
        self.reveal = false;
    }

    /// 当前来源是否已有可供浏览的媒体服务器分类树（不随搜索词变化）。
    pub fn has_server_tree(&self) -> bool {
        plugin::active().server_kind().is_some()
            && active_server_tree().is_some_and(|tree| !tree.is_empty())
    }

    /// 媒体服务器左侧导航：根分类与当前路径上展开的子目录（不含影片）。
    pub fn jellyfin_sidebar_items(&self) -> Vec<LibrarySidebarItem> {
        let Some(tree) = active_server_tree() else {
            return Vec::new();
        };
        if tree.is_empty() {
            return Vec::new();
        }
        let mut items = Vec::new();
        items.push(LibrarySidebarItem {
            path: Vec::new(),
            name: "我的媒体".to_owned(),
            kind: LibraryNodeKind::Library,
            count: tree.film_total(),
            depth: 0,
            active: self.jellyfin_path.is_empty(),
            loaded: true,
        });
        collect_sidebar_items(&tree.roots, &[], &self.jellyfin_path, 1, &mut items);
        items.truncate(80);
        items
    }

    /// 是否可沿当前浏览层级返回上一级（媒体服务器目录或 B 站分区详情）。
    pub fn can_go_back(&self) -> bool {
        if !self.query.trim().is_empty() {
            return false;
        }
        (self.has_server_tree() && !self.jellyfin_path.is_empty())
            || (self.bili_mode() && self.bili.selected_category.is_some())
    }

    /// 返回上一级：媒体服务器弹出末级路径，B 站分区返回分类列表。
    pub fn go_back(&mut self) -> bool {
        if !self.can_go_back() {
            return false;
        }
        if self.has_server_tree() && !self.jellyfin_path.is_empty() {
            self.jellyfin_path.pop();
        } else if self.bili_mode() && self.bili.selected_category.is_some() {
            self.bili.back_to_categories();
        } else {
            return false;
        }
        self.query.clear();
        self.selected = 0;
        self.scroll = 0.0;
        self.reveal = false;
        true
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
        if plugin::active() == plugin::SourceId::Bilibili
            && self.bili.search_keyword != self.query.trim()
        {
            self.bili.search = BiliListState::default();
            self.bili.search_keyword.clear();
            self.bili.load_more_requested = false;
        }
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

    /// 当前来源是否为 Bilibili 插件。
    pub fn bili_mode(&self) -> bool {
        plugin::active() == plugin::SourceId::Bilibili
    }

    /// 当前是否处于 Bilibili 全站搜索结果视图。
    pub fn bili_search_active(&self) -> bool {
        self.bili_mode() && !self.query.trim().is_empty()
    }

    fn bili_list_entries(section: &BiliListState, loading_text: &str) -> Vec<LibraryEntry> {
        let mut entries: Vec<LibraryEntry> = section
            .items
            .iter()
            .map(|item| LibraryEntry::Film(item.film))
            .collect();
        if let Some(error) = &section.error {
            entries.push(LibraryEntry::BiliStatus {
                text: format!("加载失败：{error} · 点击重试"),
                retry: true,
            });
            return entries;
        }
        if section.loading || section.loading_more || !section.loaded_once {
            let text = if section.items.is_empty() {
                loading_text.to_owned()
            } else {
                "正在加载更多…".to_owned()
            };
            entries.push(LibraryEntry::BiliStatus { text, retry: false });
            return entries;
        }
        if section.items.is_empty() {
            entries.push(LibraryEntry::BiliStatus {
                text: "这里还没有内容".to_owned(),
                retry: false,
            });
        } else if section.has_more {
            entries.push(LibraryEntry::BiliMore);
        }
        entries
    }

    fn bili_entries(&self) -> Vec<LibraryEntry> {
        let query = self.query.trim();
        if !query.is_empty() {
            if self.bili.search_keyword != query {
                let mut entries: Vec<LibraryEntry> = self
                    .bili
                    .search
                    .items
                    .iter()
                    .map(|item| LibraryEntry::Film(item.film))
                    .collect();
                entries.push(LibraryEntry::BiliStatus {
                    text: "正在搜索 B 站视频…".to_owned(),
                    retry: false,
                });
                return entries;
            }
            return Self::bili_list_entries(&self.bili.search, "正在搜索 B 站视频…");
        }
        match self.bili.tab {
            BiliTab::Home => Self::bili_list_entries(&self.bili.home, "正在加载首页推荐…"),
            BiliTab::Categories => {
                if let Some((_, name)) = &self.bili.selected_category {
                    Self::bili_list_entries(
                        &self.bili.category_list,
                        &format!("正在加载「{name}」分区…"),
                    )
                } else {
                    CATEGORIES
                        .iter()
                        .map(|category| LibraryEntry::BiliCategory {
                            rid: category.rid,
                            name: category.name.to_owned(),
                        })
                        .collect()
                }
            }
            BiliTab::History => Self::bili_list_entries(&self.bili.history, "正在加载观看历史…"),
            BiliTab::Library => self.results().into_iter().map(LibraryEntry::Film).collect(),
        }
    }

    /// Bilibili 模式题头右侧摘要。
    pub fn bili_summary(&self) -> Option<String> {
        if !self.bili_mode() {
            return None;
        }
        let query = self.query.trim();
        if !query.is_empty() || self.bili_search_active() {
            let count = self.bili.search.items.len();
            let suffix = if self.bili.is_loading(&self.query) {
                " · 加载中"
            } else {
                ""
            };
            return Some(format!("全站搜索 · {count} 部{suffix}"));
        }
        match self.bili.tab {
            BiliTab::Home => {
                let suffix = if self.bili.home.loading {
                    " · 加载中"
                } else {
                    ""
                };
                Some(format!(
                    "首页推荐 · {} 部{suffix}",
                    self.bili.home.items.len()
                ))
            }
            BiliTab::Categories => {
                if let Some((_, name)) = &self.bili.selected_category {
                    let suffix = if self.bili.category_list.loading {
                        " · 加载中"
                    } else {
                        ""
                    };
                    Some(format!(
                        "分区 · {name} · {} 部{suffix}",
                        self.bili.category_list.items.len()
                    ))
                } else {
                    Some(format!("分区分类 · {} 项", CATEGORIES.len()))
                }
            }
            BiliTab::History => {
                let suffix = if self.bili.history.loading {
                    " · 加载中"
                } else {
                    ""
                };
                Some(format!(
                    "观看历史 · {} 部{suffix}",
                    self.bili.history.items.len()
                ))
            }
            BiliTab::Library => None,
        }
    }

    /// 当前来源是否为抖音插件。
    pub fn douyin_mode(&self) -> bool {
        plugin::active() == plugin::SourceId::Douyin
    }

    /// 当前是否处于抖音全站搜索结果视图。
    pub fn douyin_search_active(&self) -> bool {
        self.douyin_mode() && !self.query.trim().is_empty()
    }

    fn douyin_list_entries(section: &DouyinListState, loading_text: &str) -> Vec<LibraryEntry> {
        let mut entries: Vec<LibraryEntry> = section
            .items
            .iter()
            .map(|item| LibraryEntry::Film(item.film))
            .collect();
        if let Some(error) = &section.error {
            entries.push(LibraryEntry::BiliStatus {
                text: format!("加载失败：{error} · 点击重试"),
                retry: true,
            });
            return entries;
        }
        if section.loading || section.loading_more || !section.loaded_once {
            let text = if section.items.is_empty() {
                loading_text.to_owned()
            } else {
                "正在加载更多…".to_owned()
            };
            entries.push(LibraryEntry::BiliStatus { text, retry: false });
            return entries;
        }
        if section.items.is_empty() {
            entries.push(LibraryEntry::BiliStatus {
                text: "这里还没有内容".to_owned(),
                retry: false,
            });
        } else if section.has_more {
            entries.push(LibraryEntry::BiliMore);
        }
        entries
    }

    fn douyin_entries(&self) -> Vec<LibraryEntry> {
        let query = self.query.trim();
        if !query.is_empty() {
            if self.douyin.search_keyword != query {
                let mut entries: Vec<LibraryEntry> = self
                    .douyin
                    .search
                    .items
                    .iter()
                    .map(|item| LibraryEntry::Film(item.film))
                    .collect();
                entries.push(LibraryEntry::BiliStatus {
                    text: "正在搜索抖音视频…".to_owned(),
                    retry: false,
                });
                return entries;
            }
            return Self::douyin_list_entries(&self.douyin.search, "正在搜索抖音视频…");
        }
        match self.douyin.tab {
            DouyinTab::Home => Self::douyin_list_entries(&self.douyin.home, "正在加载抖音推荐…"),
            DouyinTab::History => {
                Self::douyin_list_entries(&self.douyin.history, "正在加载抖音观看历史…")
            }
            DouyinTab::Collection => {
                Self::douyin_list_entries(&self.douyin.collection, "正在加载抖音收藏…")
            }
        }
    }

    /// 抖音模式题头右侧摘要。
    pub fn douyin_summary(&self) -> Option<String> {
        if !self.douyin_mode() {
            return None;
        }
        let query = self.query.trim();
        if !query.is_empty() {
            let count = self.douyin.search.items.len();
            let suffix = if self.douyin.is_loading(query) {
                " · 加载中"
            } else {
                ""
            };
            return Some(format!("全站搜索 · {count} 部{suffix}"));
        }
        match self.douyin.tab {
            DouyinTab::Home => {
                let suffix = if self.douyin.home.loading {
                    " · 加载中"
                } else {
                    ""
                };
                Some(format!(
                    "首页推荐 · {} 部{suffix}",
                    self.douyin.home.items.len()
                ))
            }
            DouyinTab::History => {
                let suffix = if self.douyin.history.loading {
                    " · 加载中"
                } else {
                    ""
                };
                Some(format!(
                    "观看历史 · {} 部{suffix}",
                    self.douyin.history.items.len()
                ))
            }
            DouyinTab::Collection => {
                let suffix = if self.douyin.collection.loading {
                    " · 加载中"
                } else {
                    ""
                };
                Some(format!(
                    "收藏 · {} 部{suffix}",
                    self.douyin.collection.items.len()
                ))
            }
        }
    }

    /// 当前列表行：Jellyfin 浏览模式展示当前文件夹的子节点，其余模式展示搜索结果。
    pub fn entries(&self) -> Vec<LibraryEntry> {
        if self.bili_mode() {
            return self.bili_entries();
        }
        if self.douyin_mode() {
            return self.douyin_entries();
        }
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
