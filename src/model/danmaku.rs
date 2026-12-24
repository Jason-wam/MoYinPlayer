//! 弹幕模型：单条弹幕、显示偏好与当前影片的弹幕加载状态。
//!
//! 同时服务 Bilibili 在线弹幕与本地外挂 XML 弹幕。弹幕按时间点（毫秒）排序后
//! 由放映框逐帧按当前播放位置绘制，因而暂停、拖动进度与倍速都会天然同步。

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// 弹幕内容版本号来源：全局递增，保证不同 `DanmakuState` 实例（如测试或重新构建的状态）
/// 即使经历相同的装载次数也不会复用旧缓存的版本号。
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

pub const DANMAKU_OPACITY_MIN: u8 = 20;
/// 显示区域与密度按 10% 为一档，范围 10%–100%。
pub const DANMAKU_LAYOUT_MIN: u8 = 10;
pub const DANMAKU_LAYOUT_STEP: u8 = 10;
pub const DANMAKU_FONT_LABELS: [&str; 3] = ["小", "标准", "大"];
pub const DANMAKU_FONT_SCALES: [f32; 3] = [0.85, 1.0, 1.25];

/// 单条弹幕（Bilibili seg.so 或本地 XML）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DanmakuItem {
    /// 相对视频开头的出现时间（毫秒）。
    pub time_ms: u32,
    /// 弹幕模式：1–3 滚动、4 底部、5 顶部、6 逆向滚动、7 高级（按滚动处理）。
    pub mode: u8,
    /// 原始字号（通常 18 / 25 / 36）。
    pub size: u8,
    /// 0xRRGGBB 文本颜色。
    pub color: u32,
    pub text: String,
}

impl DanmakuItem {
    /// 是否为固定在画面底部显示的弹幕。
    pub fn is_bottom(&self) -> bool {
        self.mode == 4
    }

    /// 是否为固定在画面顶部显示的弹幕。
    pub fn is_top(&self) -> bool {
        self.mode == 5
    }

    /// 是否为从右向左滚动的弹幕（逆向滚动 6 也归入滚动轨道，仅方向不同）。
    pub fn is_scrolling(&self) -> bool {
        matches!(self.mode, 1 | 2 | 3 | 6 | 7)
    }
}

/// 需要在设置里单独开关的弹幕类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DanmakuKind {
    Scrolling,
    Top,
    Bottom,
}

impl DanmakuKind {
    pub const ALL: [Self; 3] = [Self::Scrolling, Self::Top, Self::Bottom];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Scrolling => "滚动弹幕",
            Self::Top => "顶部弹幕",
            Self::Bottom => "底部弹幕",
        }
    }

    pub const fn hint(self) -> &'static str {
        match self {
            Self::Scrolling => "从右向左滚动，含逆向与高级弹幕",
            Self::Top => "固定在画面上方",
            Self::Bottom => "固定在画面下方",
        }
    }
}

/// 弹幕显示偏好（持久化到 `state.json`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DanmakuSettings {
    /// 不透明度百分比（20–100）。
    pub opacity: u8,
    /// 字号档位索引，对应 [`DANMAKU_FONT_LABELS`] / [`DANMAKU_FONT_SCALES`]。
    pub font_size: u8,
    /// 弹幕显示区域：仅占用画面顶部高度的百分比（10–100，按 10 步进）。
    pub area: u8,
    /// 弹幕密度：同屏弹幕轨道与数量的百分比（10–100，按 10 步进）。
    pub density: u8,
    pub show_scrolling: bool,
    pub show_top: bool,
    pub show_bottom: bool,
}

impl Default for DanmakuSettings {
    fn default() -> Self {
        Self {
            opacity: 90,
            font_size: 1,
            area: 100,
            density: 100,
            show_scrolling: true,
            show_top: true,
            show_bottom: true,
        }
    }
}

impl DanmakuSettings {
    /// 夹取越界字段，兼容手改配置或旧版本。
    pub fn normalized(mut self) -> Self {
        self.opacity = self.opacity.clamp(DANMAKU_OPACITY_MIN, 100);
        self.font_size = self.font_size.min((DANMAKU_FONT_SCALES.len() - 1) as u8);
        self.area = snap_layout_percent(self.area);
        self.density = snap_layout_percent(self.density);
        self
    }

    pub fn area_ratio(self) -> f32 {
        f32::from(snap_layout_percent(self.area)) / 100.0
    }

    pub fn density_ratio(self) -> f32 {
        f32::from(snap_layout_percent(self.density)) / 100.0
    }

    pub fn opacity_f32(self) -> f32 {
        f32::from(self.opacity.clamp(DANMAKU_OPACITY_MIN, 100)) / 100.0
    }

    pub fn font_scale(self) -> f32 {
        DANMAKU_FONT_SCALES[(self.font_size as usize).min(DANMAKU_FONT_SCALES.len() - 1)]
    }

    pub fn font_label(self) -> &'static str {
        DANMAKU_FONT_LABELS[(self.font_size as usize).min(DANMAKU_FONT_LABELS.len() - 1)]
    }

    pub fn allows_kind(self, kind: DanmakuKind) -> bool {
        match kind {
            DanmakuKind::Scrolling => self.show_scrolling,
            DanmakuKind::Top => self.show_top,
            DanmakuKind::Bottom => self.show_bottom,
        }
    }

    pub fn set_kind(&mut self, kind: DanmakuKind, visible: bool) {
        match kind {
            DanmakuKind::Scrolling => self.show_scrolling = visible,
            DanmakuKind::Top => self.show_top = visible,
            DanmakuKind::Bottom => self.show_bottom = visible,
        }
    }

    /// 某条弹幕当前是否允许显示（未知模式默认隐藏）。
    pub fn allows(self, item: &DanmakuItem) -> bool {
        if item.is_top() {
            self.show_top
        } else if item.is_bottom() {
            self.show_bottom
        } else if item.is_scrolling() {
            self.show_scrolling
        } else {
            false
        }
    }
}

/// 把显示区域 / 密度夹取到 10–100 并吸附到 10% 档位。
pub fn snap_layout_percent(value: u8) -> u8 {
    let clamped = value.clamp(DANMAKU_LAYOUT_MIN, 100);
    let step = DANMAKU_LAYOUT_STEP.max(1);
    let stepped = ((clamped + step / 2) / step) * step;
    stepped.clamp(DANMAKU_LAYOUT_MIN, 100)
}

/// 当前影片的弹幕加载与显示状态（数据不落盘，偏好持久化在 `AppConfig`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DanmakuState {
    /// 弹幕总开关（默认开启，加载到弹幕后直接显示）。
    pub enabled: bool,
    /// 透明度、字号与按类型屏蔽设置。
    pub settings: DanmakuSettings,
    /// 当前数据归属的影片 id（Bilibili `bili-<bvid>` 或本地影片 id）；不一致时不绘制。
    pub film_id: Option<String>,
    pub items: Vec<DanmakuItem>,
    pub loading: bool,
    pub failed: bool,
    /// 弹幕内容版本号：数据装载 / 清空时取新的全局版本号，供渲染层缓存稳定轨道与文本排版。
    pub revision: u64,
}

impl Default for DanmakuState {
    fn default() -> Self {
        Self {
            enabled: true,
            settings: DanmakuSettings::default(),
            film_id: None,
            items: Vec::new(),
            loading: false,
            failed: false,
            revision: 0,
        }
    }
}

impl DanmakuState {
    fn bump_revision(&mut self) {
        self.revision = NEXT_REVISION.fetch_add(1, Ordering::Relaxed);
    }

    /// 开始为某部影片准备弹幕；只有切换影片时才清空旧数据。
    pub fn begin(&mut self, film_id: &str) {
        if self.film_id.as_deref() != Some(film_id) {
            self.film_id = Some(film_id.to_owned());
            self.items.clear();
            self.bump_revision();
        }
        self.loading = true;
        self.failed = false;
    }

    /// 提交某部影片的弹幕结果；若期间已切到别的影片则丢弃。
    pub fn finish(&mut self, film_id: &str, mut items: Vec<DanmakuItem>) {
        if self.film_id.as_deref() != Some(film_id) {
            return;
        }
        items.sort_by_key(|item| item.time_ms);
        self.items = items;
        self.loading = false;
        self.failed = false;
        self.bump_revision();
    }

    /// 标记某部影片的弹幕加载失败（不反复自动重试）。
    pub fn fail(&mut self, film_id: &str) {
        if self.film_id.as_deref() != Some(film_id) {
            return;
        }
        self.loading = false;
        self.failed = true;
    }

    /// 清空当前弹幕数据（切换来源或退出登录时调用；保留用户显示偏好）。
    pub fn clear(&mut self) {
        self.film_id = None;
        self.items.clear();
        self.loading = false;
        self.failed = false;
        self.bump_revision();
    }

    /// 当前是否已为 `film_id` 完成加载（成功或失败都不再自动重试）。
    pub fn settled_for(&self, film_id: &str) -> bool {
        self.film_id.as_deref() == Some(film_id) && !self.loading
    }

    /// 当前影片是否可以绘制弹幕。
    pub fn ready_for(&self, film_id: &str) -> bool {
        self.enabled && self.film_id.as_deref() == Some(film_id) && !self.items.is_empty()
    }
}
