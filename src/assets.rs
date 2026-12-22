//! 内嵌资源：8 张影片剧照、预模糊环境光纹理与 27 枚 SVG 图标纹理。

use std::cell::RefCell;
use std::collections::HashMap;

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

struct LiveFrame {
    seq: u64,
    handle: TextureHandle,
}

pub struct Assets {
    films: HashMap<&'static str, TextureHandle>,
    ambients: HashMap<&'static str, TextureHandle>,
    icons: HashMap<Icon, TextureHandle>,
    /// 真实扫描影片生成的缩略图（键为 `Film::id`）。
    dynamic_films: RefCell<HashMap<String, TextureHandle>>,
    /// 正在播放的真实画面帧（按帧序号去重上传）。
    live_frame: RefCell<Option<LiveFrame>>,
}

impl Assets {
    pub fn load(ctx: &Context) -> Self {
        let mut films = HashMap::new();
        let mut ambients = HashMap::new();

        for (name, bytes) in FILM_FILES {
            let decoded = image::load_from_memory(bytes)
                .unwrap_or_else(|err| panic!("decode film art {name}: {err}"))
                .to_rgba8();
            let (w, h) = decoded.dimensions();
            let color =
                ColorImage::from_rgba_unmultiplied([w as usize, h as usize], decoded.as_raw());
            films.insert(
                name,
                ctx.load_texture(format!("film-{name}"), color, TextureOptions::LINEAR),
            );

            // 环境光：强模糊 + 压暗后的低分辨率纹理，放大后得到柔和的背景色场。
            let small = image::imageops::resize(&decoded, 48, 27, FilterType::Triangle);
            let blurred = box_blur(&small, 2);
            let (bw, bh) = blurred.dimensions();
            let ambient =
                ColorImage::from_rgba_unmultiplied([bw as usize, bh as usize], blurred.as_raw());
            ambients.insert(
                name,
                ctx.load_texture(
                    format!("ambient-{name}"),
                    ambient,
                    TextureOptions {
                        magnification: eframe::egui::TextureFilter::Linear,
                        minification: eframe::egui::TextureFilter::Linear,
                        wrap_mode: eframe::egui::TextureWrapMode::ClampToEdge,
                        mipmap_mode: None,
                    },
                ),
            );
        }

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

        Self {
            films,
            ambients,
            icons,
            dynamic_films: RefCell::new(HashMap::new()),
            live_frame: RefCell::new(None),
        }
    }

    /// 为真实影片上传缩略图（RGBA 未预乘）。
    pub fn set_thumbnail(
        &self,
        ctx: &Context,
        film_id: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> TextureId {
        let image = ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba);
        let handle = ctx.load_texture(format!("thumb-{film_id}"), image, TextureOptions::LINEAR);
        let id = handle.id();
        self.dynamic_films
            .borrow_mut()
            .insert(film_id.to_owned(), handle);
        id
    }

    /// 清空真实影片缩略图（重新扫描前调用）。
    pub fn clear_dynamic(&self) {
        self.dynamic_films.borrow_mut().clear();
    }

    /// 取影片对应的纹理：真实扫描影片优先用缩略图，否则退回内置剧照占位。
    pub fn film_for(&self, film: &crate::model::film::Film) -> TextureId {
        if let Some(handle) = self.dynamic_films.borrow().get(film.id) {
            return handle.id();
        }
        self.film(film.img)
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

    pub fn clear_live(&self) {
        *self.live_frame.borrow_mut() = None;
    }

    pub fn film(&self, file: &str) -> eframe::egui::TextureId {
        self.films
            .get(file)
            .unwrap_or_else(|| panic!("missing film texture {file}"))
            .id()
    }

    pub fn ambient(&self, file: &str) -> eframe::egui::TextureId {
        self.ambients
            .get(file)
            .unwrap_or_else(|| panic!("missing ambient texture {file}"))
            .id()
    }

    pub fn icon(&self, icon: Icon) -> eframe::egui::TextureId {
        self.icons
            .get(&icon)
            .unwrap_or_else(|| panic!("missing icon texture {}", icon.key()))
            .id()
    }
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
