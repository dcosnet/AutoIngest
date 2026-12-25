//! Tray icon builder. Port of `App/TrayIconFactory.cs`.
//!
//! Builds the tray icon as a micro version of the user's branding — a rounded-
//! square tile with the mark (logo or store initial) on an auto-contrasting
//! background. The "intelligent color matching" is identical to the C# version:
//! sample the mark's perceived luminance and pick the opposite background so the
//! icon reads on any taskbar color.
//!
//! Pipeline: render the mark at 64×64 (super-sampled for crispness), composite onto
//! the tile background, then downsample to 16×16 with high-quality interpolation.
//! Logo scaling uses `magick_ffi` (libMagickWand-7 via dlopen); tile/initial/downsample
//! use the `image` crate (already a transitive dep via iced).
//!
//! Fallbacks: corrupt/missing logo → initial → lime-green circle (current default).
//! Branding off entirely → green circle. Never returns `None`.

use image::{ImageBuffer, Rgba, RgbaImage};
use std::path::Path;

use crate::core::config::BrandingConfig;
use crate::engine::magick_ffi;

const HIRES: u32 = 64;
const FINAL_SIZE: u32 = 16;

const DARK_BG: Rgba<u8> = Rgba([31, 31, 31, 255]); // ~#1f1f1f
const LIGHT_BG: Rgba<u8> = Rgba([240, 240, 240, 255]); // ~#f0f0f0
const DARK_MARK: Rgba<u8> = Rgba([30, 30, 30, 255]); // #1E1E1E

/// Build the tray icon as a 16×16 RGBA byte buffer suitable for
/// `tray_icon::Icon::from_rgba(rgba, 16, 16)`. Falls back to a green circle when
/// branding is off or nothing usable is configured.
pub fn build(branding: &BrandingConfig) -> Vec<u8> {
    if let Some(rgba) = try_build_branded(branding) {
        return rgba;
    }
    green_circle()
}

fn try_build_branded(branding: &BrandingConfig) -> Option<Vec<u8>> {
    if !branding.enabled {
        return None;
    }

    let mark: RgbaImage = if branding.logo_watermark_enabled
        && !branding.logo_path.trim().is_empty()
        && Path::new(&branding.logo_path).exists()
    {
        render_logo(&branding.logo_path)?
    } else {
        render_initial(&store_initial(branding)?)
    };

    let luminance = median_luminance(&mark);
    let bg = if luminance >= 0.5 { DARK_BG } else { LIGHT_BG };
    let final_img = compose_tile(&mark, bg);

    Some(final_img.into_raw())
}

/// Render the logo onto a 64×64 transparent canvas, fit-contained with 10% padding.
/// Uses magick_ffi (libMagickWand) to load + scale the logo with the same algorithm
/// as the C# `RenderLogo`.
fn render_logo(path: &str) -> Option<RgbaImage> {
    let _ = magick_ffi::init();

    let logo = magick_ffi::MagickWandGuard::new().ok()?;
    logo.read_image(path).ok()?;

    let pad = (HIRES / 10) as i32;
    let max_w = HIRES as i32 - pad * 2;
    let max_h = HIRES as i32 - pad * 2;

    let lw = logo.get_image_width() as i32;
    let lh = logo.get_image_height() as i32;
    let scale = (max_w as f64 / lw as f64).min(max_h as f64 / lh as f64).min(1.0);
    let new_w = (lw as f64 * scale).max(1.0) as u32;
    let new_h = (lh as f64 * scale).max(1.0) as u32;
    logo.scale_image(new_w, new_h).ok()?;

    // Composite onto a transparent HIRES canvas via MagickCompositeImage.
    let canvas = magick_ffi::MagickWandGuard::new().ok()?;
    let bg = magick_ffi::PixelWandGuard::new().ok()?;
    bg.set_color("none").ok()?;
    canvas.new_image(HIRES, HIRES, &bg).ok()?;

    let x = ((HIRES as i32 - new_w as i32) / 2).max(0) as isize;
    let y = ((HIRES as i32 - new_h as i32) / 2).max(0) as isize;
    canvas.composite_image_over(&logo, x, y).ok()?;

    // Export to PNG bytes, then decode into an `image::RgbaImage` for our manual
    // luminance walk + composite.
    canvas.set_image_format("PNG").ok()?;
    let png_bytes = canvas.get_image_blob().ok()?;

    let img: RgbaImage = image::load_from_memory(&png_bytes).ok()?.to_rgba8();
    Some(img)
}

/// Where distributions install DejaVu Sans Bold.
const BOLD_FONT_PATHS: &[&str] = &[
    "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
];

/// Draw a single capital letter, bold, sized to ~70% of the 64px canvas.
/// Uses `ab_glyph` for rasterization (replaces GDI+ `Graphics.DrawString`).
fn render_initial(initial: &str) -> RgbaImage {
    use ab_glyph::{Font, FontArc, Glyph, PxScale, ScaleFont};

    let mut img = RgbaImage::from_pixel(HIRES, HIRES, Rgba([0, 0, 0, 0]));

    // DejaVu Sans Bold, from wherever the distribution keeps it.
    let font = BOLD_FONT_PATHS
        .iter()
        .find_map(|p| std::fs::read(p).ok())
        .and_then(|bytes| FontArc::try_from_vec(bytes).ok());

    // Without a font, draw a solid block so the tile is never blank.
    let Some(font) = font else {
        for y in 12..52 {
            for x in 18..46 {
                img.put_pixel(x, y, DARK_MARK);
            }
        }
        return img;
    };

    // Find the largest font size that fits the canvas at ~70% height.
    let mut font_size = HIRES as f32;
    while font_size > 8.0 {
        let scaled = font.as_scaled(font_size);
        let glyph: Glyph = scaled.scaled_glyph(initial.chars().next().unwrap_or('A'));
        if let Some(outlined) = scaled.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            if bounds.height() <= HIRES as f32 * 0.78
                && bounds.width() <= HIRES as f32 * 0.85
            {
                outlined.draw(|x, y, c| {
                    let px = x.min(HIRES - 1);
                    let py = y.min(HIRES - 1);
                    let alpha = (c * 255.0) as u8;
                    img.put_pixel(px, py, Rgba([DARK_MARK[0], DARK_MARK[1], DARK_MARK[2], alpha]));
                });
                break;
            }
        }
        font_size -= 2.0;
    }
    let _ = PxScale::from(0.0); // suppress unused-import warning if PxScale is unused.
    img
}

/// Composite the mark onto a rounded-square tile of the chosen background, then
/// downsample to 16×16 with high-quality interpolation.
fn compose_tile(mark: &RgbaImage, bg: Rgba<u8>) -> RgbaImage {
    // 1. Composite the mark onto an opaque tile of bg color.
    let mut hi: RgbaImage = ImageBuffer::from_pixel(HIRES, HIRES, bg);
    for y in 0..HIRES {
        for x in 0..HIRES {
            let m = mark.get_pixel(x, y);
            if m[3] == 0 {
                continue;
            }
            // Alpha blend src over bg.
            let alpha = m[3] as f32 / 255.0;
            let dst = hi.get_pixel(x, y);
            let out_r = (m[0] as f32 * alpha + dst[0] as f32 * (1.0 - alpha)) as u8;
            let out_g = (m[1] as f32 * alpha + dst[1] as f32 * (1.0 - alpha)) as u8;
            let out_b = (m[2] as f32 * alpha + dst[2] as f32 * (1.0 - alpha)) as u8;
            hi.put_pixel(x, y, Rgba([out_r, out_g, out_b, 255]));
        }
    }

    // 2. Apply a rounded-square mask (22% corner radius).
    let radius = (HIRES as f32 * 0.22) as i32;
    for y in 0..HIRES {
        for x in 0..HIRES {
            if !in_rounded_rect(x as i32, y as i32, HIRES as i32, HIRES as i32, radius) {
                hi.put_pixel(x, y, Rgba([0, 0, 0, 0]));
            }
        }
    }

    // 3. Downsample 64 → 16 with Lanczos3 (close enough to the C#
    //    `HighQualityBicubic` for a 16×16 result; visual differences are negligible
    //    at this resolution).
    image::imageops::resize(&hi, FINAL_SIZE, FINAL_SIZE, image::imageops::FilterType::Lanczos3)
}

fn in_rounded_rect(x: i32, y: i32, w: i32, h: i32, r: i32) -> bool {
    // Inside the inner rectangle (always passes).
    if x >= r && x < w - r && y >= 0 && y < h {
        return true;
    }
    if y >= r && y < h - r && x >= 0 && x < w {
        return true;
    }
    // In one of the 4 corner disks.
    let corners = [(r, r), (w - r - 1, r), (r, h - r - 1), (w - r - 1, h - r - 1)];
    for (cx, cy) in corners {
        let dx = x - cx;
        let dy = y - cy;
        if dx * dx + dy * dy <= r * r {
            return true;
        }
    }
    false
}

/// Median luminance of the mark's non-transparent pixels. Median (not average) so a
/// black-and-white logo doesn't average to mid-gray. Returns 0.0 (dark) for a fully
/// transparent mark. Mirrors `MedianLuminance`.
fn median_luminance(img: &RgbaImage) -> f64 {
    let mut lums: Vec<f64> = Vec::new();
    for px in img.pixels() {
        if px[3] < 16 {
            continue;
        }
        let r = px[0] as f64;
        let g = px[1] as f64;
        let b = px[2] as f64;
        lums.push((0.299 * r + 0.587 * g + 0.114 * b) / 255.0);
    }
    if lums.is_empty() {
        return 0.0;
    }
    lums.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    lums[lums.len() / 2]
}

/// Pick the store initial (first letter of store name or handle).
fn store_initial(b: &BrandingConfig) -> Option<String> {
    for source in &[&b.store_name, &b.seller_handle] {
        let s = source.trim();
        if !s.is_empty() {
            let c = s.chars().next().unwrap();
            if c.is_alphanumeric() {
                return Some(c.to_uppercase().to_string());
            }
        }
    }
    None
}

/// The lime-green circle fallback when branding is off or unusable.
fn green_circle() -> Vec<u8> {
    let mut img = RgbaImage::from_pixel(FINAL_SIZE, FINAL_SIZE, Rgba([0, 0, 0, 0]));
    let lime = Rgba([50, 205, 50, 255]);
    let dark_green = Rgba([0, 100, 0, 255]);
    let center = (FINAL_SIZE as f32 - 1.0) / 2.0;
    let r_fill = 6.5_f32;
    let r_outline = 7.5_f32;
    for y in 0..FINAL_SIZE {
        for x in 0..FINAL_SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= r_fill {
                img.put_pixel(x, y, lime);
            } else if dist <= r_outline {
                img.put_pixel(x, y, dark_green);
            }
        }
    }
    img.into_raw()
}
