//! 异步图片资源：内嵌剧照、环境光与 Jellyfin / Emby / Bilibili 海报全部通过 `AsyncImage` 管线后台解码。
//!
//! UI 线程只做三件事：立即返回占位纹理、轮询后台解码结果并上传就绪纹理、在有图片加载中时请求下一帧重绘。
//! 所有磁盘读取、图片解码、封面裁切和模糊都在 `moyin-async-image` 工作线程完成，避免片库首屏或切目录时卡住界面。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use eframe::egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions};
use image::imageops::FilterType;
use resvg::usvg;

use crate::icons::Icon;

const FILM_FILES: [(&str, &[u8]); 9] = [
    ("hero.jpg", include_bytes!("../assets/films/hero.jpg")),
    (
        "night-flight.jpg",
        include_bytes!("../assets/films/night-flight.jpg"),
    ),
    (
        "salt-lake.jpg",
        include_bytes!("../assets/films/salt-lake.jpg"),
    ),
    (
        "windshear.jpg",
        include_bytes!("../assets/films/windshear.jpg"),
    ),
    (
        "old-platform.jpg",
        include_bytes!("../assets/films/old-platform.jpg"),
    ),
    (
        "forest-signal.jpg",
        include_bytes!("../assets/films/forest-signal.jpg"),
    ),
    (
        "snowline.jpg",
        include_bytes!("../assets/films/snowline.jpg"),
    ),
    (
        "last-screening.jpg",
        include_bytes!("../assets/films/last-screening.jpg"),
    ),
    (
        "placeholder.jpg",
        include_bytes!("../assets/films/placeholder.jpg"),
    ),
];

/// 统一占位图文件名；异步图片未就绪或加载失败时回退到它。
const PLACEHOLDER_NAME: &str = "placeholder.jpg";
/// 同时解码的图片数量：覆盖首屏的同时，不抢占视频播放解码线程。
const DECODE_WORKERS: usize = 2;
/// 动态缩略图（扫描 / 抽帧 / 海报）纹理上限；超出后按最久未使用淘汰，避免长片库占满显存。
const MAX_DYNAMIC_TEXTURES: usize = 120;
/// 有图片正在后台解码时，轮询结果的间隔。
const POLL_INTERVAL: Duration = Duration::from_millis(16);

struct LiveFrame {
    seq: u64,
    handle: TextureHandle,
}

/// 海报磁盘缓存注册项：按影片 ID 前缀定位目录，用来源自己的确定性文件名规则找到缓存文件。
#[derive(Clone)]
struct PosterSource {
    prefix: &'static str,
    dir: PathBuf,
    file_name: fn(&str) -> String,
}

enum DecodeTarget {
    Film(&'static str),
    Ambient(&'static str),
    Poster(String),
}

enum DecodeSource {
    Film(&'static [u8]),
    Ambient(&'static [u8]),
    Poster(PathBuf),
}

struct DecodeJob {
    key: String,
    target: DecodeTarget,
    source: DecodeSource,
    generation: u64,
}

struct DecodeResult {
    key: String,
    target: Option<DecodeTarget>,
    generation: u64,
    poster: bool,
    /// `(width, height, rgba)`；读取或解码失败时为 `None`。
    pixels: Option<(usize, usize, Vec<u8>)>,
}

struct PoolQueue {
    jobs: VecDeque<DecodeJob>,
    shutdown: bool,
}

struct DecodePool {
    queue: Mutex<PoolQueue>,
    wake: Condvar,
    results: Sender<DecodeResult>,
}

impl DecodePool {
    fn start() -> (Arc<Self>, Receiver<DecodeResult>) {
        let (tx, rx) = mpsc::channel::<DecodeResult>();
        let pool = Arc::new(Self {
            queue: Mutex::new(PoolQueue {
                jobs: VecDeque::new(),
                shutdown: false,
            }),
            wake: Condvar::new(),
            results: tx,
        });
        for index in 0..DECODE_WORKERS {
            let worker = Arc::clone(&pool);
            let _ = std::thread::Builder::new()
                .name(format!("moyin-async-image-{index}"))
                .spawn(move || worker.work());
        }
        (pool, rx)
    }

    fn submit(&self, job: DecodeJob) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.shutdown {
            return;
        }
        queue.jobs.push_back(job);
        drop(queue);
        self.wake.notify_one();
    }

    fn shutdown(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.shutdown = true;
        queue.jobs.clear();
        drop(queue);
        self.wake.notify_all();
    }

    fn work(self: Arc<Self>) {
        loop {
            let job = {
                let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                while queue.jobs.is_empty() && !queue.shutdown {
                    queue = self.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
                }
                if queue.shutdown {
                    return;
                }
                queue.jobs.pop_front()
            };
            let Some(job) = job else {
                continue;
            };
            let key = job.key.clone();
            let generation = job.generation;
            let poster = matches!(job.target, DecodeTarget::Poster(_));
            let target = Some(job.target);
            let pixels = decode_job(job.source);
            let _ = self.results.send(DecodeResult {
                key,
                target,
                generation,
                poster,
                pixels,
            });
        }
    }
}

fn decode_job(source: DecodeSource) -> Option<(usize, usize, Vec<u8>)> {
    match source {
        DecodeSource::Film(bytes) => {
            let decoded = image::load_from_memory(bytes).ok()?.to_rgba8();
            let (w, h) = decoded.dimensions();
            Some((w as usize, h as usize, decoded.into_raw()))
        }
        DecodeSource::Ambient(bytes) => {
            let decoded = image::load_from_memory(bytes).ok()?.to_rgba8();
            let small = image::imageops::resize(&decoded, 48, 27, FilterType::Triangle);
            let blurred = box_blur(&small, 2);
            let (w, h) = blurred.dimensions();
            Some((w as usize, h as usize, blurred.into_raw()))
        }
        DecodeSource::Poster(path) => {
            let bytes = std::fs::read(path).ok()?;
            let poster = crate::model::jellyfin::decode_poster_rgba(&bytes)?;
            Some((poster.width, poster.height, poster.rgba))
        }
    }
}

struct DynamicTexture {
    handle: TextureHandle,
    last_used: u64,
}

pub struct Assets {
    /// 内嵌剧照（含 placeholder）；除占位图外均由后台解码后插入。
    films: RefCell<HashMap<&'static str, TextureHandle>>,
    /// 预模糊环境光；按需后台生成。
    ambients: RefCell<HashMap<&'static str, TextureHandle>>,
    icons: HashMap<Icon, TextureHandle>,
    /// 真实影片缩略图（本地扫描 / 抽帧 / 远程海报），键为 `Film::id`。
    dynamic_films: RefCell<HashMap<String, DynamicTexture>>,
    /// 远程海报缓存目录，以及按 ID 前缀查找路径的规则。
    poster_sources: RefCell<Vec<PosterSource>>,
    /// 已经确认磁盘上不存在的海报，避免每帧重复 stat。
    poster_missing: RefCell<HashSet<String>>,
    /// 已绘制但磁盘上没有远程封面的影片 ID，由应用层取走并按需联网补图。
    cover_requests: RefCell<HashSet<String>>,
    /// 已排队或正在后台解码的图片键。
    pending: RefCell<HashSet<String>>,
    /// 解码失败的内嵌图片，避免每帧重试。
    film_failed: RefCell<HashSet<&'static str>>,
    /// 动态封面代次：清空 / 局部失效后递增，旧后台结果直接丢弃。
    generation: Cell<u64>,
    /// 动态纹理最近使用序号（用于 LRU 淘汰）。
    use_tick: Cell<u64>,
    pool: Arc<DecodePool>,
    results: Receiver<DecodeResult>,
    ambient_fallback: TextureHandle,
    /// 正在播放的真实画面帧（按帧序号去重上传）。
    live_frame: RefCell<Option<LiveFrame>>,
}

impl Assets {
    pub fn load(ctx: &Context) -> Self {
        // 占位图体积极小，启动时同步解码一次，保证首帧所有图片区域都有统一占位而不阻塞界面。
        let placeholder_bytes = film_bytes(PLACEHOLDER_NAME).expect("placeholder.jpg 内嵌资源缺失");
        let decoded = image::load_from_memory(placeholder_bytes)
            .unwrap_or_else(|err| panic!("decode film art {PLACEHOLDER_NAME}: {err}"))
            .to_rgba8();
        let (pw, ph) = decoded.dimensions();
        let placeholder = ctx.load_texture(
            "film-placeholder",
            ColorImage::from_rgba_unmultiplied([pw as usize, ph as usize], decoded.as_raw()),
            TextureOptions::LINEAR,
        );
        let mut films = HashMap::new();
        films.insert(PLACEHOLDER_NAME, placeholder);

        let mut icons = HashMap::new();
        for icon in Icon::ALL {
            let options = usvg::Options::default();
            let tree = usvg::Tree::from_str(icon.svg(), &options, &usvg::Resolvers::default())
                .unwrap_or_else(|err| panic!("parse icon {}: {err}", icon.key()));
            let size = 96u32;
            let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)
                .unwrap_or_else(|| panic!("allocate icon pixmap {}", icon.key()));
            let scale = size as f32 / tree.size().width().max(1.0);
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::from_scale(scale, scale),
                &mut pixmap.as_mut(),
            );
            let color =
                ColorImage::from_rgba_premultiplied([size as usize, size as usize], pixmap.data());
            icons.insert(
                icon,
                ctx.load_texture(
                    format!("icon-{}", icon.key()),
                    color,
                    TextureOptions::LINEAR,
                ),
            );
        }

        // 环境光兜底：尚未加载对应剧照时返回 1×1 深色纹理，避免背景闪烁或 panic。
        let ambient_fallback = ctx.load_texture(
            "ambient-fallback",
            ColorImage::from_rgba_unmultiplied([1, 1], &[17, 24, 32, 255]),
            TextureOptions::LINEAR,
        );

        let (pool, results) = DecodePool::start();
        Self {
            films: RefCell::new(films),
            ambients: RefCell::new(HashMap::new()),
            icons,
            dynamic_films: RefCell::new(HashMap::new()),
            poster_sources: RefCell::new(Vec::new()),
            poster_missing: RefCell::new(HashSet::new()),
            cover_requests: RefCell::new(HashSet::new()),
            pending: RefCell::new(HashSet::new()),
            film_failed: RefCell::new(HashSet::new()),
            generation: Cell::new(1),
            use_tick: Cell::new(0),
            pool,
            results,
            ambient_fallback,
            live_frame: RefCell::new(None),
        }
    }

    /// 注册某个片库来源的海报缓存目录（前缀如 `jellyfin-` / `emby-` / `bili-`）。
    pub fn register_poster_source(
        &self,
        prefix: &'static str,
        dir: PathBuf,
        file_name: fn(&str) -> String,
    ) {
        let mut sources = self.poster_sources.borrow_mut();
        sources.retain(|source| source.prefix != prefix);
        sources.push(PosterSource {
            prefix,
            dir,
            file_name,
        });
    }

    /// 轮询后台解码结果并上传就绪纹理；在 UI 线程每帧调用。
    pub fn poll(&self, ctx: &Context) {
        let current_generation = self.generation.get();
        let mut dirty = false;
        loop {
            match self.results.try_recv() {
                Ok(result) => {
                    self.pending.borrow_mut().remove(&result.key);
                    if result.poster && result.generation != current_generation {
                        continue;
                    }
                    let target = result.target;
                    let Some((width, height, rgba)) = result.pixels else {
                        match target {
                            Some(DecodeTarget::Poster(film_id)) => {
                                self.poster_missing.borrow_mut().insert(film_id);
                            }
                            Some(DecodeTarget::Film(name)) => {
                                self.film_failed.borrow_mut().insert(name);
                            }
                            _ => {}
                        }
                        continue;
                    };
                    let Some(target) = target else {
                        continue;
                    };
                    let image = ColorImage::from_rgba_unmultiplied([width, height], &rgba);
                    match target {
                        DecodeTarget::Film(name) => {
                            let handle = ctx.load_texture(
                                format!("film-{name}"),
                                image,
                                TextureOptions::LINEAR,
                            );
                            self.films.borrow_mut().insert(name, handle);
                        }
                        DecodeTarget::Ambient(name) => {
                            let handle = ctx.load_texture(
                                format!("ambient-{name}"),
                                image,
                                TextureOptions {
                                    magnification: eframe::egui::TextureFilter::Linear,
                                    minification: eframe::egui::TextureFilter::Linear,
                                    wrap_mode: eframe::egui::TextureWrapMode::ClampToEdge,
                                    mipmap_mode: None,
                                },
                            );
                            self.ambients.borrow_mut().insert(name, handle);
                        }
                        DecodeTarget::Poster(film_id) => {
                            let handle = ctx.load_texture(
                                format!("thumb-{film_id}-{}", result.generation),
                                image,
                                TextureOptions::LINEAR,
                            );
                            self.insert_dynamic(film_id, handle);
                        }
                    }
                    dirty = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        if dirty {
            ctx.request_repaint();
        }
        if !self.pending.borrow().is_empty() {
            ctx.request_repaint_after(POLL_INTERVAL);
        }
    }

    /// 为真实影片直接上传已解码的缩略图（RGBA 未预乘）。本地扫描缩略图与测试辅助入口使用；
    /// 远程海报和磁盘缓存不走这里，而是通过 `film_for` 按需异步解码。
    pub fn set_thumbnail(
        &self,
        ctx: &Context,
        film_id: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> TextureId {
        let image = ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba);
        let handle = ctx.load_texture(
            format!("thumb-{film_id}-direct"),
            image,
            TextureOptions::LINEAR,
        );
        let id = handle.id();
        self.insert_dynamic(film_id.to_owned(), handle);
        id
    }

    fn insert_dynamic(&self, film_id: String, handle: TextureHandle) {
        let tick = self.next_tick();
        let mut dynamic = self.dynamic_films.borrow_mut();
        dynamic.insert(
            film_id,
            DynamicTexture {
                handle,
                last_used: tick,
            },
        );
        while dynamic.len() > MAX_DYNAMIC_TEXTURES {
            let oldest = dynamic
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(id, _)| id.clone());
            let Some(oldest) = oldest else {
                break;
            };
            dynamic.remove(&oldest);
        }
    }

    fn next_tick(&self) -> u64 {
        let tick = self.use_tick.get().wrapping_add(1);
        self.use_tick.set(tick);
        tick
    }

    /// 清空全部动态缩略图（重新扫描 / 切换来源前调用）；在途后台结果会按代次丢弃。
    pub fn clear_dynamic(&self) {
        self.invalidate_inner(|_| true);
    }

    /// 丢弃指定影片的缓存缩略图，下次绘制时按需重新异步加载。
    pub fn invalidate(&self, film_id: &str) {
        self.invalidate_inner(|id| id == film_id);
    }

    /// 丢弃一批影片的缓存缩略图（远程加载新封面 / 抽帧完成时调用）。
    pub fn invalidate_many(&self, film_ids: &[String]) {
        self.invalidate_inner(|id| film_ids.iter().any(|target| target == id));
    }

    /// 丢弃某个来源前缀下的全部缓存缩略图（如重新登录后清空 `bili-` 封面）。
    pub fn invalidate_prefix(&self, prefix: &str) {
        self.invalidate_inner(|id| id.starts_with(prefix));
    }

    fn invalidate_inner(&self, matches: impl Fn(&str) -> bool) {
        let mut dynamic = self.dynamic_films.borrow_mut();
        dynamic.retain(|id, _| !matches(id));
        drop(dynamic);
        let mut missing = self.poster_missing.borrow_mut();
        missing.retain(|id| !matches(id));
        drop(missing);
        let mut failed_retry = self.film_failed.borrow_mut();
        film_failed_retain(&mut failed_retry, &matches);
        drop(failed_retry);
        let next = self.generation.get().wrapping_add(1).max(1);
        self.generation.set(next);
        // 旧代次的海报任务保留在队列中但结果会被丢弃；pending 键按代次编号，互不影响。
    }

    /// 取影片对应的纹理：命中动态缩略图则返回；否则按需异步请求海报或内嵌剧照，未就绪时返回统一占位图。
    /// 查询已上传图片纹理的像素尺寸，用于按 cover 方式裁切而不拉伸变形。
    pub fn texture_size(&self, texture: TextureId) -> Option<eframe::egui::Vec2> {
        if let Some(entry) = self
            .dynamic_films
            .borrow()
            .values()
            .find(|entry| entry.handle.id() == texture)
        {
            return Some(entry.handle.resolution_vec2());
        }
        self.films
            .borrow()
            .values()
            .find(|handle| handle.id() == texture)
            .map(|handle| handle.resolution_vec2())
    }

    pub fn film_for(&self, film: &crate::model::film::Film) -> TextureId {
        if let Some(id) = self.touch_dynamic(film.id) {
            return id;
        }
        if film.img != PLACEHOLDER_NAME && !film.img.is_empty() {
            return self.film(film.img);
        }
        let loading = self.request_poster(film.id);
        if !loading
            && ["bili-", "douyin-", "maccms-", "jellyfin-", "emby-"]
                .iter()
                .any(|prefix| film.id.starts_with(prefix))
        {
            self.cover_requests.borrow_mut().insert(film.id.to_owned());
        }
        self.placeholder()
    }

    /// 取走本帧绘制期间发现「本地无缓存封面」的远程影片 ID（去重），供应用层按需联网补图。
    pub fn take_cover_requests(&self) -> Vec<String> {
        let mut requests = self.cover_requests.borrow_mut();
        if requests.is_empty() {
            return Vec::new();
        }
        std::mem::take(&mut *requests).into_iter().collect()
    }

    fn touch_dynamic(&self, film_id: &str) -> Option<TextureId> {
        let tick = self.next_tick();
        let mut dynamic = self.dynamic_films.borrow_mut();
        let entry = dynamic.get_mut(film_id)?;
        entry.last_used = tick;
        Some(entry.handle.id())
    }

    fn placeholder(&self) -> TextureId {
        self.films
            .borrow()
            .get(PLACEHOLDER_NAME)
            .map(|handle| handle.id())
            .unwrap_or(TextureId::Managed(0))
    }

    /// 安排指定影片的海报后台读取与解码；返回是否正在加载（已经排队或正在解码）。
    fn request_poster(&self, film_id: &str) -> bool {
        if self.poster_missing.borrow().contains(film_id) {
            return false;
        }
        let generation = self.generation.get();
        let key = format!("poster:{generation}:{film_id}");
        if self.pending.borrow().contains(&key) {
            return true;
        }
        let Some((path, _prefix)) = self.poster_path(film_id) else {
            return false;
        };
        if !path.is_file() {
            self.poster_missing.borrow_mut().insert(film_id.to_owned());
            return false;
        }
        self.enqueue(
            key,
            DecodeTarget::Poster(film_id.to_owned()),
            DecodeSource::Poster(path),
            generation,
        )
    }

    fn poster_path(&self, film_id: &str) -> Option<(PathBuf, &'static str)> {
        let sources = self.poster_sources.borrow();
        let source = sources
            .iter()
            .find(|source| film_id.starts_with(source.prefix))?;
        let path = source.dir.join((source.file_name)(film_id));
        Some((path, source.prefix))
    }

    fn enqueue(
        &self,
        key: String,
        target: DecodeTarget,
        source: DecodeSource,
        generation: u64,
    ) -> bool {
        if !self.pending.borrow_mut().insert(key.clone()) {
            return true;
        }
        self.pool.submit(DecodeJob {
            key,
            target,
            source,
            generation,
        });
        true
    }

    /// 上传/更新实时播放帧；`seq` 未变化时跳过。返回是否更新了纹理。
    pub fn upload_live(
        &self,
        ctx: &Context,
        seq: u64,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> bool {
        if let Some(live) = self.live_frame.borrow().as_ref() {
            if live.seq == seq {
                return false;
            }
        }
        let image = ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba);
        // 复用同一张 GPU 纹理并原地更新，避免每帧创建 / 销毁纹理造成卡顿。
        let mut slot = self.live_frame.borrow_mut();
        if let Some(live) = slot.as_mut() {
            if live.handle.resolution() == [width as usize, height as usize] {
                live.handle.set(image, TextureOptions::LINEAR);
                live.seq = seq;
                return true;
            }
        }
        let handle = ctx.load_texture("live-frame", image, TextureOptions::LINEAR);
        *slot = Some(LiveFrame { seq, handle });
        true
    }

    pub fn live_id(&self) -> Option<TextureId> {
        self.live_frame.borrow().as_ref().map(|f| f.handle.id())
    }

    /// 当前实时画面纹理的像素尺寸；未播放时返回 `None`。
    pub fn live_size(&self) -> Option<eframe::egui::Vec2> {
        self.live_frame
            .borrow()
            .as_ref()
            .map(|f| f.handle.resolution_vec2())
    }

    pub fn clear_live(&self) {
        *self.live_frame.borrow_mut() = None;
    }

    /// 内嵌剧照纹理；未就绪时后台加载并返回统一占位图。
    pub fn film(&self, file: &str) -> TextureId {
        if let Some(handle) = self.films.borrow().get(file) {
            return handle.id();
        }
        if file == PLACEHOLDER_NAME {
            return self.placeholder();
        }
        if let Some(bytes) = film_bytes(file) {
            if !self.film_failed.borrow().contains(file) {
                let name = FILM_FILES
                    .iter()
                    .find(|(name, _)| *name == file)
                    .map(|(name, _)| *name);
                if let Some(name) = name {
                    self.enqueue(
                        format!("film:{name}"),
                        DecodeTarget::Film(name),
                        DecodeSource::Film(bytes),
                        0,
                    );
                }
            }
        }
        self.placeholder()
    }

    /// 背景环境光纹理；未就绪时后台生成并返回统一深色兜底纹理。
    pub fn ambient(&self, file: &str) -> TextureId {
        if let Some(handle) = self.ambients.borrow().get(file) {
            return handle.id();
        }
        let name = FILM_FILES
            .iter()
            .find(|(name, _)| *name == file)
            .map(|(name, _)| *name);
        if let Some(name) = name {
            if let Some((_, bytes)) = FILM_FILES.iter().find(|(file_name, _)| *file_name == name) {
                self.enqueue(
                    format!("ambient:{name}"),
                    DecodeTarget::Ambient(name),
                    DecodeSource::Ambient(bytes),
                    0,
                );
            }
        }
        self.ambient_fallback.id()
    }

    pub fn icon(&self, icon: Icon) -> TextureId {
        self.icons
            .get(&icon)
            .unwrap_or_else(|| panic!("missing icon texture {}", icon.key()))
            .id()
    }
}

impl Drop for Assets {
    fn drop(&mut self) {
        self.pool.shutdown();
    }
}

fn film_bytes(name: &str) -> Option<&'static [u8]> {
    FILM_FILES
        .iter()
        .find(|(file, _)| *file == name)
        .map(|(_, bytes)| *bytes)
}

fn film_failed_retain(set: &mut HashSet<&'static str>, matches: &impl Fn(&str) -> bool) {
    set.retain(|name| !matches(name));
}

fn box_blur(src: &image::RgbaImage, passes: usize) -> image::RgbaImage {
    let (w, h) = src.dimensions();
    let mut current = src.clone();
    for _ in 0..passes {
        let mut next = image::RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0u32; 4];
                let mut count = 0u32;
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let nx = (x as i32 + dx).clamp(0, w as i32 - 1) as u32;
                        let ny = (y as i32 + dy).clamp(0, h as i32 - 1) as u32;
                        let px = current.get_pixel(nx, ny);
                        for c in 0..4 {
                            sum[c] += px[c] as u32;
                        }
                        count += 1;
                    }
                }
                next.put_pixel(
                    x,
                    y,
                    image::Rgba([
                        (sum[0] / count) as u8,
                        (sum[1] / count) as u8,
                        (sum[2] / count) as u8,
                        255,
                    ]),
                );
            }
        }
        current = next;
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::RawInput;

    fn sample_poster_bytes() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(64, 36, image::Rgba([200, 40, 60, 255]));
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    }

    #[test]
    fn film_for_returns_placeholder_then_swaps_in_async_poster() {
        let ctx = Context::default();
        let assets = Assets::load(&ctx);
        let dir = std::env::temp_dir().join(format!(
            "moyin-async-image-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let film_id = "bili-BVASYNC0001";
        let poster_path = dir.join(crate::model::bilibili::poster_file_name(film_id));
        std::fs::write(&poster_path, sample_poster_bytes()).unwrap();
        assets.register_poster_source(
            "bili-",
            dir.clone(),
            crate::model::bilibili::poster_file_name,
        );

        let mut film = crate::model::film::FILMS[0];
        film.id = film_id;
        film.img = PLACEHOLDER_NAME;

        // 首次绘制必须立即返回统一占位图，同时在后台排队读取缓存海报。
        let placeholder = assets.film_for(&film);
        let first = assets.film_for(&film);
        assert_eq!(first, placeholder);
        assert!(assets
            .pending
            .borrow()
            .iter()
            .any(|key| key.contains(film_id)));

        let mut loaded = false;
        for _ in 0..300 {
            std::thread::sleep(Duration::from_millis(5));
            let mut out = ctx.run_ui(RawInput::default(), |_| {});
            out.textures_delta.clear();
            assets.poll(&ctx);
            if assets.film_for(&film) != placeholder {
                loaded = true;
                break;
            }
        }
        assert!(loaded, "异步海报应在后台解码完成后自动替换占位图");
        assert!(assets.dynamic_films.borrow().contains_key(film_id));

        // 缺失封面的影片只探测一次磁盘，持续回退占位图。
        let mut missing = crate::model::film::FILMS[0];
        missing.id = "bili-BVMISSING";
        missing.img = PLACEHOLDER_NAME;
        assert_eq!(assets.film_for(&missing), placeholder);
        assert!(assets.poster_missing.borrow().contains("bili-BVMISSING"));
        assert!(assets.pending.borrow().is_empty());
        assert_eq!(
            assets.take_cover_requests(),
            vec!["bili-BVMISSING".to_owned()]
        );
        assert!(assets.take_cover_requests().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
