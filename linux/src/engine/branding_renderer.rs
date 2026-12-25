//! Burns visible branding into a photo in place. Port of `Engine/BrandingRenderer.cs`.
//!
//! Called from `image_converter::convert_to_jpg` BEFORE metadata stripping (watermarks
//! are pixels, not metadata, so they survive anything), and BEFORE EXIF copyright is
//! written. Two independent overlays:
//!
//!   - Logo: a PNG composited onto the image at an anchor, with adjustable opacity
//!     and an optional scale-to-width. Drawn first so the text can sit on top of it.
//!   - Text: the seller's store name / handle / URL drawn as a single line at an
//!     anchor, with adjustable opacity baked into the fill color.
//!
//! Anchors use percentage-based margins (2% of image dimension, inset from the
//! chosen edge/corner) so the watermark lands sensibly on any photo size. A missing
//! logo file, an unreadable image or a font problem skips that one overlay and is
//! reported back; it never fails the conversion.

use std::path::Path;

use crate::consts;
use crate::core::config::{BrandingConfig, WatermarkPosition};
use crate::engine::magick_ffi::{DrawingWandGuard, MagickWandGuard, PixelWandGuard};

/// Apply whichever overlays `branding` enables to the image in `wand`, in place.
/// Nothing happens when branding is disabled or both overlays are off. Returns the
/// problems of overlays that were skipped; an empty list means all were drawn.
pub fn apply(wand: &MagickWandGuard, branding: &BrandingConfig) -> Vec<String> {
    let mut problems = Vec::new();
    if !branding.enabled {
        return problems;
    }
    if branding.logo_watermark_enabled {
        if let Err(e) = apply_logo(wand, branding) {
            problems.push(format!("logo: {}", e));
        }
    }
    if branding.text_watermark_enabled {
        if let Err(e) = apply_text(wand, branding) {
            problems.push(format!("text: {}", e));
        }
    }
    problems
}

fn apply_logo(wand: &MagickWandGuard, b: &BrandingConfig) -> Result<(), String> {
    if b.logo_path.trim().is_empty() {
        return Err("no logo file chosen".to_string());
    }
    if !Path::new(&b.logo_path).is_file() {
        return Err(format!("{} not found", b.logo_path));
    }

    let logo = MagickWandGuard::new()?;
    logo.read_image(&b.logo_path)?;

    let host_w = wand.get_image_width() as i32;
    let host_h = wand.get_image_height() as i32;

    // Scale: either to a % of host width, or leave at native size. Clamp the scale
    // so a fat logo can't exceed 60% of the photo width (matches the C# clamp).
    if b.logo_scale_percent > 0 {
        let mut target_w = (host_w as f64 * (b.logo_scale_percent as f64) / 100.0) as i32;
        let max_w = (host_w as f64 * 0.6) as i32;
        if target_w > max_w {
            target_w = max_w;
        }
        let lw = logo.get_image_width() as i32;
        let lh = logo.get_image_height() as i32;
        if target_w > 0 && (lw - target_w).abs() > 1 {
            let new_h = (lh as f64 * (target_w as f64 / lw as f64)).max(1.0) as u32;
            logo.scale_image(target_w as u32, new_h)?;
        }
    }

    // Opacity: multiply alpha channel by a fraction in [0.05, 1.0]. Matches the C#
    // `logo.Evaluate(Channels.Alpha, Multiply, frac)`.
    let frac = clamp(b.logo_opacity as f64 / 100.0, 0.05, 1.0);
    if frac < 1.0 {
        logo.evaluate_alpha_multiply(frac)?;
    }

    let lw = logo.get_image_width() as i32;
    let lh = logo.get_image_height() as i32;
    let (x, y) = anchor(host_w, host_h, lw, lh, b.logo_position);
    wand.composite_image_over(&logo, x as isize, y as isize)
}

fn apply_text(wand: &MagickWandGuard, b: &BrandingConfig) -> Result<(), String> {
    let text = build_text(b);
    if text.trim().is_empty() {
        return Ok(());
    }

    let host_w = wand.get_image_width() as i32;
    let host_h = wand.get_image_height() as i32;

    // Point size scales with image width, floored at 12. Same formula as C#.
    let point_size = (12.0_f64).max(host_w as f64 * 0.022);

    // Opacity becomes the fill's alpha. White text over a black shadow, both at
    // the same opacity.
    let frac = clamp(b.text_opacity as f64 / 100.0, 0.05, 1.0);

    // Measure with the real font; when ImageMagick cannot, estimate as the C#
    // version does (`length × size × 0.5`).
    let measure = text_wand(point_size, "white", frac)?;
    let (text_width, text_height, ascent) = match wand.text_metrics(&measure.0, &text) {
        Some(m) => (m.width, m.height, m.ascent),
        None => (text.chars().count() as f64 * point_size * 0.5, point_size * 1.2, point_size),
    };

    let tw = text_width.ceil() as i32;
    let th = text_height.ceil() as i32;
    let (tx, box_top) = anchor(host_w, host_h, tw, th, b.text_position);
    let baseline_y = box_top + ascent as i32;

    // Shadow first (offset 1px down-right for legibility), then the main fill on top.
    draw_text(wand, &text, tx + 1, baseline_y + 1, point_size, "black", frac)?;
    draw_text(wand, &text, tx, baseline_y, point_size, "white", frac)?;
    Ok(())
}

/// A drawing wand set up for the watermark font, plus the pixel wand holding its
/// fill color (kept alive alongside it).
fn text_wand(point_size: f64, color: &str, frac: f64) -> Result<(DrawingWandGuard, PixelWandGuard), String> {
    let dw = DrawingWandGuard::new()?;
    let pw = PixelWandGuard::new()?;
    pw.set_color(color)?;
    // Alpha is a normalized 0..1 double in MagickCore.
    pw.set_alpha(frac);
    dw.set_fill_color(&pw);
    // DejaVu Sans Bold is on nearly every Linux desktop; when ImageMagick does not
    // know it, its default font is used instead.
    let _ = dw.set_font("DejaVu-Sans-Bold");
    dw.set_font_size(point_size);
    Ok((dw, pw))
}

fn draw_text(
    wand: &MagickWandGuard,
    text: &str,
    x: i32,
    y: i32,
    point_size: f64,
    color: &str,
    frac: f64,
) -> Result<(), String> {
    let (dw, _fill) = text_wand(point_size, color, frac)?;
    dw.annotation(x as f64, y as f64, text);
    wand.draw_image(&dw)
}

/// Build the single watermark line from whichever store fields are populated.
/// e.g. "ReelDeals  ·  @reeldeals  ·  ebay.com/usr/reeldeals". Empty parts skipped.
fn build_text(b: &BrandingConfig) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !b.store_name.trim().is_empty() {
        parts.push(b.store_name.trim().to_string());
    }
    if !b.seller_handle.trim().is_empty() {
        let mut h = b.seller_handle.trim().to_string();
        if !h.starts_with('@') {
            h.insert(0, '@');
        }
        parts.push(h);
    }
    if !b.store_url.trim().is_empty() {
        parts.push(b.store_url.trim().to_string());
    }
    parts.join("  \u{00b7}  ")
}

/// Resolve the top-left pixel of a box of size (w,h) placed at `pos` within a host
/// of size (host_w, host_h), with a 2% margin from the edges. Port of `Anchor`.
fn anchor(host_w: i32, host_h: i32, w: i32, h: i32, pos: WatermarkPosition) -> (i32, i32) {
    let mx = (host_w as f64 * consts::BRANDING_MARGIN_PCT) as i32;
    let my = (host_h as f64 * consts::BRANDING_MARGIN_PCT) as i32;
    match pos {
        WatermarkPosition::TopLeft => (mx, my),
        WatermarkPosition::TopRight => (host_w - w - mx, my),
        WatermarkPosition::BottomLeft => (mx, host_h - h - my),
        WatermarkPosition::BottomRight => (host_w - w - mx, host_h - h - my),
        WatermarkPosition::Center => ((host_w - w) / 2, (host_h - h) / 2),
    }
}

fn clamp(v: f64, min: f64, max: f64) -> f64 {
    if v < min {
        min
    } else if v > max {
        max
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::BrandingConfig;

    #[test]
    fn build_text_combines_parts_with_middle_dot() {
        let b = BrandingConfig {
            store_name: "ReelDeals".to_string(),
            seller_handle: "reeldeals".to_string(),
            store_url: "ebay.com/usr/reeldeals".to_string(),
            ..BrandingConfig::default()
        };
        assert_eq!(
            build_text(&b),
            "ReelDeals  \u{00b7}  @reeldeals  \u{00b7}  ebay.com/usr/reeldeals"
        );
    }

    #[test]
    fn build_text_skips_empty_parts() {
        let b = BrandingConfig {
            store_name: "OnlyStore".to_string(),
            ..BrandingConfig::default()
        };
        assert_eq!(build_text(&b), "OnlyStore");
    }

    #[test]
    fn build_text_adds_at_prefix_to_handle() {
        let b = BrandingConfig {
            seller_handle: "reeldeals".to_string(),
            ..BrandingConfig::default()
        };
        assert_eq!(build_text(&b), "@reeldeals");
    }

    #[test]
    fn build_text_keeps_existing_at_prefix() {
        let b = BrandingConfig {
            seller_handle: "@reeldeals".to_string(),
            ..BrandingConfig::default()
        };
        assert_eq!(build_text(&b), "@reeldeals");
    }

    #[test]
    fn anchor_corners() {
        let (x, y) = anchor(1000, 1000, 100, 50, WatermarkPosition::TopLeft);
        assert_eq!((x, y), (20, 20)); // 2% margin
        let (x, y) = anchor(1000, 1000, 100, 50, WatermarkPosition::BottomRight);
        assert_eq!((x, y), (880, 930));
        let (x, y) = anchor(1000, 1000, 100, 50, WatermarkPosition::Center);
        assert_eq!((x, y), (450, 475));
    }
}
