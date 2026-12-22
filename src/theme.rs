//! 墨映 MOYIN 视觉令牌与字体安装。
//!
//! 对齐参考稿 :root 变量与字号；界面全部从这里取色、取字体。

use std::sync::Arc;

use eframe::egui::{
    self, Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Visuals,
};

// ── 色彩 ────────────────────────────────────────────────────────────────
pub const CANVAS: Color32 = rgb(0x0B, 0x11, 0x17);
pub const PANEL: Color32 = rgb(0x0F, 0x17, 0x1F);
pub const PANEL_2: Color32 = rgb(0x15, 0x21, 0x2B);
pub const PANEL_3: Color32 = rgb(0x1B, 0x2A, 0x35);
pub const INK: Color32 = rgb(0xF0, 0xF2, 0xED);
pub const INK_2: Color32 = rgb(0xC2, 0xCD, 0xCE);
pub const INK_3: Color32 = rgb(0x93, 0xA5, 0xA8);
pub const INK_4: Color32 = rgb(0x7E, 0x91, 0x95);
pub const ACCENT: Color32 = rgb(0xF2, 0xA1, 0x3D);
pub const ACCENT_2: Color32 = rgb(0xFF, 0xB5, 0x52);
pub const ACCENT_INK: Color32 = rgb(0x1A, 0x12, 0x07);
pub const WORLD: Color32 = rgb(0x1D, 0x40, 0x48);

pub const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(
        (r as u32 * a as u32 / 255) as u8,
        (g as u32 * a as u32 / 255) as u8,
        (b as u32 * a as u32 / 255) as u8,
        a,
    )
}

/// 把 RGB 常量按 alpha(u8) 变成预乘色，便于做边框与遮罩。
pub fn with_alpha(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_premultiplied(
        (color.r() as u32 * alpha as u32 / 255) as u8,
        (color.g() as u32 * alpha as u32 / 255) as u8,
        (color.b() as u32 * alpha as u32 / 255) as u8,
        alpha,
    )
}

pub fn line() -> Color32 {
    rgba(0xE2, 0xED, 0xEA, 26)
}

pub fn line_strong() -> Color32 {
    rgba(0xE2, 0xED, 0xEA, 46)
}

pub fn accent_soft() -> Color32 {
    rgba(0xF2, 0xA1, 0x3D, 33)
}

pub fn accent_line() -> Color32 {
    rgba(0xF2, 0xA1, 0x3D, 87)
}

pub fn panel_bg() -> Color32 {
    rgba(0x0D, 0x14, 0x1B, 219)
}

pub fn white_alpha(alpha: u8) -> Color32 {
    rgba(0xFF, 0xFF, 0xFF, alpha)
}

pub fn ink_alpha(alpha: u8) -> Color32 {
    rgba(0xEC, 0xF4, 0xF0, alpha)
}

// ── 圆角 / 间距 / 尺寸 ───────────────────────────────────────────────────
pub const RADIUS_SHELL: u8 = 20;
pub const RADIUS_FRAME: u8 = 16;
pub const RADIUS_CARD: u8 = 10;
pub const RADIUS_CONTROL: u8 = 6;
pub const RADIUS_PILL: u8 = 255;

pub const HOVER_SECS: f32 = 0.18;

// ── 字体 ────────────────────────────────────────────────────────────────
pub const FAMILY_DISPLAY: &str = "shutter-display";
const FAMILY_REGULAR: &str = "shutter-regular";
const FAMILY_MEDIUM: &str = "shutter-medium";
const FAMILY_SEMIBOLD: &str = "shutter-semibold";
const FAMILY_MONO: &str = "shutter-mono";
const FAMILY_KR: &str = "shutter-korean";

const NOTO_REGULAR: &[u8] = include_bytes!("../assets/fonts/NotoSansSC-Regular.ttf");
const NOTO_MEDIUM: &[u8] = include_bytes!("../assets/fonts/NotoSansSC-Medium.ttf");
const NOTO_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/NotoSansSC-SemiBold.ttf");
const JETBRAINS_REGULAR: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");
const JETBRAINS_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-SemiBold.ttf");
/// 韩文回退字体（Noto Sans CJK KR 的韩文字符子集）；SC 字体不含谚文，缺它会出现方块乱码。
const NOTO_KR: &[u8] = include_bytes!("../assets/fonts/NotoSansKR-Regular.otf");

fn display_font_bytes() -> Option<Vec<u8>> {
    // DIN Condensed 是 macOS 自带字体；其它平台回退到 Noto Semibold，保持可运行。
    #[cfg(target_os = "macos")]
    {
        let path = "/System/Library/Fonts/Supplemental/DIN Condensed Bold.ttf";
        return std::fs::read(path).ok();
    }
    #[cfg(target_os = "windows")]
    {
        let path = r"C:\Windows\Fonts\bahnschrift.ttf";
        return std::fs::read(path).ok();
    }
    #[allow(unreachable_code)]
    None
}

pub fn font_definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();

    for (name, bytes) in [
        (FAMILY_REGULAR, NOTO_REGULAR),
        (FAMILY_MEDIUM, NOTO_MEDIUM),
        (FAMILY_SEMIBOLD, NOTO_SEMIBOLD),
        (FAMILY_MONO, JETBRAINS_REGULAR),
        (FAMILY_KR, NOTO_KR),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    fonts.font_data.insert(
        "shutter-mono-semibold".to_owned(),
        Arc::new(FontData::from_static(JETBRAINS_SEMIBOLD)),
    );

    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.insert(0, FAMILY_REGULAR.to_owned());
    proportional.push(FAMILY_KR.to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .push(FAMILY_KR.to_owned());

    fonts.families.insert(
        FontFamily::Name(FAMILY_REGULAR.into()),
        vec![FAMILY_REGULAR.to_owned(), FAMILY_KR.to_owned()],
    );
    fonts.families.insert(
        FontFamily::Name(FAMILY_MEDIUM.into()),
        vec![
            FAMILY_MEDIUM.to_owned(),
            FAMILY_REGULAR.to_owned(),
            FAMILY_KR.to_owned(),
        ],
    );
    fonts.families.insert(
        FontFamily::Name(FAMILY_SEMIBOLD.into()),
        vec![
            FAMILY_SEMIBOLD.to_owned(),
            FAMILY_MEDIUM.to_owned(),
            FAMILY_REGULAR.to_owned(),
            FAMILY_KR.to_owned(),
        ],
    );
    fonts.families.insert(
        FontFamily::Name(FAMILY_MONO.into()),
        vec![
            FAMILY_MONO.to_owned(),
            FAMILY_REGULAR.to_owned(),
            FAMILY_KR.to_owned(),
        ],
    );
    fonts.families.insert(
        FontFamily::Name("shutter-mono-semibold".into()),
        vec![
            "shutter-mono-semibold".to_owned(),
            FAMILY_MONO.to_owned(),
            FAMILY_REGULAR.to_owned(),
            FAMILY_KR.to_owned(),
        ],
    );

    let mut display_family = Vec::new();
    if let Some(bytes) = display_font_bytes() {
        fonts.font_data.insert(
            "shutter-display-face".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        display_family.push("shutter-display-face".to_owned());
    }
    display_family.extend([
        FAMILY_SEMIBOLD.to_owned(),
        FAMILY_MEDIUM.to_owned(),
        FAMILY_REGULAR.to_owned(),
        FAMILY_KR.to_owned(),
    ]);
    fonts
        .families
        .insert(FontFamily::Name(FAMILY_DISPLAY.into()), display_family);

    fonts
}

/// 安装 SHUTTER 字体与基础风格。
pub fn install(ctx: &Context) {
    ctx.set_fonts(font_definitions());
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals = Visuals::dark();
        style.visuals.panel_fill = Color32::TRANSPARENT;
        style.visuals.window_fill = Color32::TRANSPARENT;
        style.visuals.extreme_bg_color = CANVAS;
        style.visuals.override_text_color = Some(INK);
        style.visuals.selection.bg_fill = ACCENT;
        style.visuals.selection.stroke = egui::Stroke::new(1.0, ACCENT);
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.interact_size = egui::vec2(36.0, 36.0);
    });
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_REGULAR.into()))
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_MEDIUM.into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_SEMIBOLD.into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_MONO.into()))
}

pub fn display(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_DISPLAY.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_font_families_fall_back_to_korean() {
        let fonts = font_definitions();
        assert!(
            fonts.font_data.contains_key(FAMILY_KR),
            "应内嵌韩文回退字体"
        );
        assert!(fonts
            .families
            .get(&FontFamily::Proportional)
            .unwrap()
            .contains(&FAMILY_KR.to_owned()));
        for name in [
            FAMILY_REGULAR,
            FAMILY_MEDIUM,
            FAMILY_SEMIBOLD,
            FAMILY_MONO,
            "shutter-mono-semibold",
            FAMILY_DISPLAY,
        ] {
            let chain = fonts
                .families
                .get(&FontFamily::Name(name.into()))
                .unwrap_or_else(|| panic!("缺少字体族 {name}"));
            assert!(
                chain.contains(&FAMILY_KR.to_owned()),
                "字体族 {name} 末尾应追加韩文回退，避免谚文显示为方块"
            );
        }
    }
}
