//! 个性化（0.2.4）：主题色、明暗、圆角字号，以及窗口背景图。
//!
//! 这里只管"算出东西"：`Look::theme` 生成一份 `cpui::Theme`，`build_wallpaper` 把图片
//! 解码、缩放、模糊后交给渲染器的壁纸层。界面在 `ui::look`，状态的读写散在 main。
//!
//! 壁纸的关键语义（见 cpui-render 的 `Wallpaper`）：面（侧栏、卡片、输入框）会按
//! `opacity` 与图片混合 —— 也就是说"面板透明度"就是这里的 `bg_opacity`，图越实，
//! 面板越透。文字和控件不受影响。

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use cpui::{BaseColor, Color, Theme, Wallpaper, WallpaperFit};

/// 默认强调色：和 cpui 自带的蓝一致，升级后第一眼不会变样。
pub(crate) const DEFAULT_ACCENT: &str = "#2563eb";

/// 底色系的可选名字（下标就是 `Look::base` 的存值）。
pub(crate) const BASE_NAMES: [&str; 5] = ["中性", "石板", "灰", "锌", "暖灰"];

/// 缩放模式的名字（下标就是 `Look::bg_fit` 的存值）。
pub(crate) const FIT_NAMES: [&str; 4] = ["铺满", "完整", "拉伸", "平铺"];

/// 卡面材质的名字（下标就是 `Look::material` 的存值）。
pub(crate) const MATERIAL_NAMES: [&str; 2] = ["白纸", "毛玻璃"];

/// 主题色调色板：(名字, 色值)。够用就好，想要别的可以自己填十六进制。
pub(crate) const PRESETS: [(&str, &str); 10] = [
    ("蓝", "#2563eb"),
    ("青", "#0891b2"),
    ("绿", "#16a34a"),
    ("薄荷", "#0d9488"),
    ("紫", "#7c3aed"),
    ("粉", "#db2777"),
    ("橙", "#ea580c"),
    ("琥珀", "#d97706"),
    ("红", "#dc2626"),
    ("石墨", "#52525b"),
];

/// 个性化配置。存进 settings.json 的 `look` 对象；缺字段自动用默认值。
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Look {
    /// 深色主题
    pub dark: bool,
    pub reduce_motion: bool,
    /// 主题色，`#rrggbb`
    pub accent: String,
    /// 底色系下标，见 [`BASE_NAMES`]
    pub base: u8,
    /// 控件圆角（逻辑像素）
    pub radius: f32,
    /// 正文字号（逻辑像素）
    pub font: f32,
    /// 背景图路径，空 = 纯色背景
    pub bg_image: String,
    /// 缩放模式下标，见 [`FIT_NAMES`]
    pub bg_fit: u8,
    /// 背景模糊半径（像素，作用在缩放后的图上）
    pub bg_blur: f32,
    /// 背景强度 0–100：越大图越清楚、面板越透
    pub bg_opacity: f32,
    /// 卡面材质下标，见 [`MATERIAL_NAMES`]：0 白纸（不透明实色），1 毛玻璃（糊过的壁纸透上来）
    pub material: u8,
}

impl Default for Look {
    fn default() -> Self {
        Look {
            dark: false,
            reduce_motion: false,
            accent: DEFAULT_ACCENT.into(),
            base: 3,
            radius: 6.0,
            font: 14.0,
            bg_image: String::new(),
            bg_fit: 0,
            bg_blur: 12.0,
            bg_opacity: 50.0,
            material: 0,
        }
    }
}

impl Look {
    /// 把界面上调的东西变成一份主题。每次改参数都会重算，代价很小。
    pub(crate) fn theme(&self) -> Theme {
        let base = match self.base {
            0 => BaseColor::Neutral,
            1 => BaseColor::Slate,
            2 => BaseColor::Gray,
            4 => BaseColor::Stone,
            _ => BaseColor::Zinc,
        };
        let mut t = if self.dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        t = t
            .with_base_color(base)
            .with_accent(parse_color(&self.accent))
            .with_font_size(self.font.clamp(12.0, 18.0))
            .with_radius(self.radius.clamp(0.0, 16.0));
        if self.reduce_motion {
            t.motion = 0.0;
        }
        // 有壁纸时把面色调透一点，图才能从卡片里透出来，像毛玻璃。
        // 毛玻璃材质走另一条路：面保持不透明，由 cpui 从「糊过的壁纸」里取色（`Theme::frost`），
        // 既有纹路又压得住字。两条路不能叠 —— 半透明的面再盖玻璃，只会又糊又灰。
        let glass = self.material == 1 && self.has_wall();
        if glass {
            t.frost = 1.0;
            t.surface = t.surface.alpha(1.0);
            // 玻璃面比纯白暗一点，辅助文字只微调，调多了会像蒙了层灰。
            let k = (self.bg_opacity / 100.0).clamp(0.0, 1.0);
            t.muted_foreground = t.muted_foreground.mix(t.foreground, 0.10 * k);
            t.muted = t.muted.mix(t.foreground, 0.06 * k);
        } else if self.has_wall() {
            let k = (self.bg_opacity / 100.0).clamp(0.0, 1.0);
            let depth = if self.dark { 0.36 } else { 0.50 };
            t.surface = t.surface.alpha(1.0 - depth * k);
            // 半透明卡片下面的底色不再稳定：辅助文字 / 弱色块要往前景压一档，
            // 否则 12px 的灰色副标题叠在透明白上只有 4.0:1，读起来发虚。
            t.muted_foreground = t.muted_foreground.mix(t.foreground, 0.22 * k);
            t.muted = t.muted.mix(t.foreground, 0.10 * k);
        }
        t
    }

    /// 背景参数的指纹：变了才需要重新解码图片。
    pub(crate) fn wall_key(&self) -> String {
        if self.bg_image.is_empty() {
            return String::new();
        }
        format!(
            "{}|{}|{}|{}",
            self.bg_image,
            self.bg_fit,
            self.bg_blur.round() as i32,
            self.bg_opacity.round() as i32
        )
    }

    /// 是否配了背景图（路径填了但文件没了也会返回 true，加载失败在状态栏报）。
    pub(crate) fn has_wall(&self) -> bool {
        !self.bg_image.is_empty()
    }
}

/// 内容面板底色：日志正文、图表这类高信息密度区域用。
///
/// 壁纸模式下 [`Look::theme`] 会把 `theme.surface` 调透（默认约 0.75 alpha），
/// 背景图会直接透进正文和网格里，对比度掉到读不清。这里把 alpha 拉回不透明，
/// **rgb 不变**，所以没配壁纸时和 `theme.surface` 是同一个颜色。
///
/// 侧栏、卡片、输入框继续用 `theme.surface` 保留毛玻璃，别把全局 surface 改成不透明。
pub(crate) fn content_surface(theme: &Theme) -> Color {
    theme.surface.alpha(1.0)
}

/// 数据色：日志来源标签、图表曲线、磁盘占用条这类**承载数值**的元素用。
///
/// 主题色（装饰粉）直接当文字或细线用时，在白底上只有 1.3:1 左右，几乎看不见。
/// 往前景色混 35% 把它压深一档，仍然是同一个色相，但能读清了。
pub(crate) fn data_accent(theme: &Theme) -> Color {
    theme.accent.mix(theme.foreground, 0.35)
}

/// `#rrggbb` / `rrggbb` / `#rgb` → 颜色；看不懂就用编辑器蓝，别让界面变成黑板。
pub(crate) fn parse_color(s: &str) -> Color {
    let hex = s.trim().trim_start_matches('#');
    let full = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
        _ => hex.to_string(),
    };
    u32::from_str_radix(&full, 16)
        .ok()
        .filter(|_| full.len() == 6)
        .map(Color::hex)
        .unwrap_or(Color::hex(0x2563eb))
}

/// 一张图最多按这个宽度解码，再大就缩小 —— 4K 壁纸没必要按原尺寸模糊，慢且占内存。
const MAX_W: u32 = 1920;
/// 模糊上限（像素）：再大就把图糊成一片了。
const MAX_BLUR: f32 = 40.0;
/// 要模糊时先缩到这个宽度再糊：糊完本来就看不出像素，省掉 4/5 的计算量。
/// 拖「模糊」滑块时每帧都要重算，不缩这一步就是几百毫秒一帧。
const BLUR_W: u32 = 800;
/// 平铺时单块的最大宽度：4K 壁纸按原尺寸平铺，一屏只看得到一块的一角，像放大坏了。
const TILE_W: u32 = 480;

/// 背景图缓存：解码按路径缓存，模糊按「路径 + 模式 + 半径」缓存。
/// 拖强度只换透明度、拖圆角字号根本不碰背景，全靠这层缓存省掉读盘和重糊。
#[derive(Default)]
pub(crate) struct WallCache {
    /// (路径, 解码缩放后的原图)
    src: Option<(String, image::RgbaImage)>,
    /// (路径, 缩放模式, 模糊半径, 宽, 高, 模糊后的 RGBA)
    blurred: Option<(String, u8, i32, u32, u32, Vec<u8>)>,
}

impl WallCache {
    pub(crate) fn clear(&mut self) {
        self.src = None;
        self.blurred = None;
    }
}

/// 读图 → 缩放 → 模糊 → 交给渲染器。任何一步失败都返回错误文本，由界面显示。
#[allow(dead_code)] // 测试与一次性调用用；主程序走带缓存的版本
pub(crate) fn build_wallpaper(look: &Look) -> Result<Option<Arc<Wallpaper>>, String> {
    build_wallpaper_cached(look, &mut WallCache::default())
}

/// 带缓存的版本：路径没变不读盘，模糊半径没变不重糊。
pub(crate) fn build_wallpaper_cached(
    look: &Look,
    cache: &mut WallCache,
) -> Result<Option<Arc<Wallpaper>>, String> {
    if look.bg_image.is_empty() {
        cache.clear();
        return Ok(None);
    }
    let path = look.bg_image.clone();
    if cache.src.as_ref().map(|s| s.0 != path).unwrap_or(true) {
        let img = image::open(&path).map_err(|e| format!("读不了背景图：{e}"))?;
        // 先把 alpha 拍平（Wallpaper 把透明像素当黑，PNG 透明底会变成黑边）
        let rgba = img.thumbnail(MAX_W, MAX_W * 2).to_rgba8();
        cache.src = Some((path.clone(), rgba));
        cache.blurred = None;
    }
    let src = &cache.src.as_ref().expect("刚填过").1;
    let (w0, h0) = src.dimensions();
    let blur = look.bg_blur.clamp(0.0, MAX_BLUR);
    let blur_i = blur.round() as i32;
    let hit = cache
        .blurred
        .as_ref()
        .is_some_and(|b| b.0 == path && b.1 == look.bg_fit && b.2 == blur_i);
    if !hit {
        // 平铺要按小块重复，模糊要降分辨率再糊；两者都取更小的那个宽度
        let mut target_w = w0;
        if look.bg_fit == 3 {
            target_w = target_w.min(TILE_W);
        }
        if blur >= 1.0 {
            target_w = target_w.min(BLUR_W);
        }
        let (w, h, px) = if target_w < w0 {
            let th = ((h0 as f32) * (target_w as f32 / w0 as f32))
                .round()
                .max(1.0) as u32;
            let small = image::imageops::thumbnail(src, target_w, th);
            let mut px = small.into_raw();
            if blur >= 1.0 {
                let s = target_w as f32 / w0 as f32;
                let r = ((blur * 0.5 * s).round() as usize).max(1);
                blur_rgba(&mut px, target_w as usize, th as usize, r);
            }
            (target_w, th, px)
        } else {
            let mut px = src.as_raw().clone();
            if blur >= 1.0 {
                blur_rgba(
                    &mut px,
                    w0 as usize,
                    h0 as usize,
                    (blur / 2.0).round() as usize,
                );
            }
            (w0, h0, px)
        };
        cache.blurred = Some((path.clone(), look.bg_fit, blur_i, w, h, px));
    }
    let b = cache.blurred.as_ref().expect("刚填过");
    let fit = match look.bg_fit {
        1 => WallpaperFit::Fit,
        2 => WallpaperFit::Stretch,
        3 => WallpaperFit::Tile,
        _ => WallpaperFit::Fill,
    };
    let opacity = (look.bg_opacity / 100.0).clamp(0.0, 1.0);
    Ok(Wallpaper::new(b.3, b.4, &b.5, opacity, fit).map(Arc::new))
}

/// 三次方框模糊近似高斯：分离式（先横后纵），O(w·h)，不依赖额外 crate。
/// `r` 是模糊半径，0 或 1 基本等于不动。
fn blur_rgba(px: &mut [u8], w: usize, h: usize, r: usize) {
    if r == 0 || w < 2 || h < 2 {
        return;
    }
    let mut tmp = vec![0u8; px.len()];
    for _ in 0..3 {
        box_h(px, &mut tmp, w, h, r);
        box_v(&tmp, px, w, h, r);
    }
}

/// 横向一遍：每行独立，滑窗累加，越界按边缘像素补齐。
fn box_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let win = (2 * r + 1) as u32;
    for y in 0..h {
        let row = y * w * 4;
        for c in 0..4 {
            let at = |i: usize| src[row + i * 4 + c] as u32;
            let mut sum: u32 = 0;
            for i in 0..=2 * r {
                sum += at((i as isize - r as isize).clamp(0, w as isize - 1) as usize);
            }
            for x in 0..w {
                dst[row + x * 4 + c] = (sum / win) as u8;
                let add = (x + r + 1).min(w - 1);
                let sub = x.saturating_sub(r);
                sum = sum + at(add) - at(sub);
            }
        }
    }
}

/// 纵向一遍：按列扫，逻辑同上。
fn box_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let win = (2 * r + 1) as u32;
    for x in 0..w {
        let col = x * 4;
        for c in 0..4 {
            let at = |i: usize| src[i * w * 4 + col + c] as u32;
            let mut sum: u32 = 0;
            for i in 0..=2 * r {
                sum += at((i as isize - r as isize).clamp(0, h as isize - 1) as usize);
            }
            for y in 0..h {
                dst[y * w * 4 + col + c] = (sum / win) as u8;
                let add = (y + r + 1).min(h - 1);
                let sub = y.saturating_sub(r);
                sum = sum + at(add) - at(sub);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析颜色() {
        assert_eq!(parse_color("#2563eb"), Color::hex(0x2563eb));
        assert_eq!(parse_color("2563eb"), Color::hex(0x2563eb));
        assert_eq!(parse_color("#abc"), Color::hex(0xaabbcc));
        // 乱填不 panic，退回默认蓝
        assert_eq!(parse_color("不是颜色"), Color::hex(0x2563eb));
    }

    #[test]
    fn 主题跟着配置走() {
        let mut l = Look::default();
        l.dark = true;
        l.accent = "#16a34a".into();
        l.radius = 0.0;
        let t = l.theme();
        assert!(t.is_dark());
        assert_eq!(t.accent, Color::hex(0x16a34a));
        assert_eq!(t.radius, 0.0);
    }

    #[test]
    fn 没配图就不生成壁纸() {
        let l = Look::default();
        assert_eq!(l.wall_key(), "");
        assert!(build_wallpaper(&l).unwrap().is_none());
    }

    #[test]
    fn 模糊保持尺寸且不炸() {
        // 8x6 的纯色图，模糊后依然是纯色
        let (w, h) = (8usize, 6usize);
        let mut px = vec![128u8; w * h * 4];
        blur_rgba(&mut px, w, h, 3);
        assert_eq!(px.len(), w * h * 4);
        assert!(px.chunks(4).all(|p| p[0].abs_diff(128) <= 1));
    }

    #[test]
    fn 参数变了指纹就变() {
        let mut l = Look::default();
        assert_eq!(l.wall_key(), "", "没图时永远空串，免得反复重建");
        l.bg_image = "C:/a.png".into();
        let a = l.wall_key();
        l.bg_blur += 10.0;
        assert_ne!(a, l.wall_key());
    }

    #[test]
    fn 毛玻璃要有壁纸才亮() {
        let mut l = Look {
            material: 1,
            ..Look::default()
        };
        // 没有背景图：玻璃后面是空的，别把面调透，否则卡片会变成半透明灰。
        let no_wall = l.theme();
        assert_eq!(no_wall.frost, 0.0);
        assert_eq!(no_wall.surface.a, 1.0);

        l.bg_image = "C:/a.png".into();
        let glass = l.theme();
        assert_eq!(glass.frost, 1.0);
        // 面必须不透明：毛玻璃的纹路来自糊过的壁纸，不是从半透明的面透出来的两层。
        assert_eq!(glass.surface.a, 1.0);

        l.material = 0;
        let paper = l.theme();
        assert_eq!(paper.frost, 0.0);
    }

    #[test]
    fn 老配置没有材质字段就是白纸() {
        let l: Look = serde_json::from_str(r##"{"accent":"#16a34a","dark":false}"##).unwrap();
        assert_eq!(l.material, 0);
        assert_eq!(l.accent, "#16a34a");
    }
}
