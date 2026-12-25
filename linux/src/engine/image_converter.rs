//! ImageMagick wrapper. Direct port of `Engine/ImageConverter.cs`.
//!
//! All Magick.NET calls map 1:1 to libMagickWand-7 C functions, invoked via
//! the `magick_ffi` libloading wrapper:
//!
//! | C# (Magick.NET)                                  | C (libMagickWand)                       |
//! |--------------------------------------------------|-----------------------------------------|
//! | `new MagickImage(path)`                          | `NewMagickWand` + `MagickReadImage`    |
//! | `image.AutoOrient()`                            | `MagickAutoOrientImage`                |
//! | `image.ColorSpace = sRGB`                        | `MagickTransformImageColorspace(SRGB)`  |
//! | `image.Alpha(Off)`                              | `MagickSetImageAlphaChannel(Remove)`    |
//! | `BrandingRenderer.Apply(image, branding)`        | (delegated)                              |
//! | `image.Strip()`                                  | `MagickStripImage`                      |
//! | `WriteCopyrightFields(image, branding)`          | `MagickSetImageProperty("exif:...")`   |
//! | `image.Format = Jpeg`                            | `MagickSetImageFormat("JPEG")`          |
//! | `image.Quality = q`                              | `MagickSetCompressionQuality(q)`        |
//! | `Settings.SetDefine("jpeg:optimize-coding", …)` | `MagickSetOption("jpeg:optimize-coding", "true")` |
//! | `Settings.SetDefine("jpeg:progressive", …)`      | `MagickSetOption("jpeg:progressive", "true")` |
//! | `Settings.Interlace = Line`                      | `MagickSetInterlaceScheme(LineInterlace)`|
//! | `image.Write(path)`                              | `MagickWriteImage(path)`                |
//! | `new MagickImageInfo(path)`                      | `MagickPingImage(path)`                 |
//!
//! Same operations and encoder defines as the .NET build. Output matches it to the
//! extent the two ImageMagick builds match: Magick.NET bundles its own copy, while
//! this build uses the system libMagickWand-7.

use std::path::Path;

use crate::core::config::BrandingConfig;
use crate::engine::branding_renderer;
use crate::engine::exif;
use crate::engine::magick_ffi::{self, MagickWandGuard};

/// One-time ImageMagick initialization. Loads libMagickWand via dlopen and calls
/// `MagickWandGenesis` once. Safe to call repeatedly; the error names the missing
/// library or symbol.
pub fn init() -> Result<(), String> {
    magick_ffi::init()
}

/// Convert any image format to ecommerce-optimized progressive JPG.
///
/// Behavior (matches `ImageConverter.ConvertToJpg` step-by-step):
///   1. `AutoOrient()` (if `auto_orient`) — bake in the EXIF orientation tag.
///   2. `ColorSpace = sRGB` + `Alpha(Off)` — flatten alpha onto white, sRGB color.
///   3. `BrandingRenderer::apply()` — visible watermarks burned into pixels.
///   4. `Strip()` (if `strip_exif`) — wipe EXIF/XMP/GPS metadata.
///   5. `WriteCopyrightFields` (if branding.exif_copyright_enabled) — write the
///      seller's Artist/Copyright/ImageDescription as the only surviving metadata.
///   6. Encode as progressive optimized JPG at `quality`.
pub fn convert_to_jpg(
    input: &Path,
    output: &Path,
    quality: u32,
    auto_orient: bool,
    strip_exif: bool,
    branding: &BrandingConfig,
) -> Result<(), String> {
    init()?;

    let input_str = input.to_str().ok_or("non-UTF8 input path")?;
    let output_str = output.to_str().ok_or("non-UTF8 output path")?;

    let wand = MagickWandGuard::new()?;
    wand.read_image(input_str)?;

    if auto_orient {
        wand.auto_orient();
    }

    // sRGB colorspace + flatten alpha (drop transparency onto white, mirroring
    // the C# `Alpha(Off)` semantics — JPEG has no alpha channel).
    wand.transform_colorspace_srgb();
    wand.set_image_alpha_remove();

    // Branding (visible watermarks), burned in before strip so they survive as
    // pixels. A skipped overlay does not fail the photo.
    let _skipped_overlays = branding_renderer::apply(&wand, branding);

    // Strip metadata. Done after AutoOrient (orientation already baked into pixels)
    // and after branding (watermarks are pixels, not metadata).
    if strip_exif {
        wand.strip_image();
    }

    // EXIF copyright: written after strip, so only this metadata survives.
    write_copyright_fields(&wand, branding)?;

    // Encode progressive optimized JPEG. Same defines as the C# build for
    // byte-for-byte parity.
    wand.set_image_format("JPEG")?;
    wand.set_compression_quality(quality);
    wand.set_option("jpeg:optimize-coding", "true")?;
    wand.set_option("jpeg:progressive", "true")?;
    wand.set_interlace_line();

    wand.write_image(output_str)?;
    Ok(())
}

/// True if ImageMagick can decode the file at `path`. Used by the importer as the
/// strong-verify step (a non-zero size JPG that fails to re-decode is corrupt).
/// Mirrors `ImageConverter.CanRead`.
pub fn can_read(path: &Path) -> bool {
    magick_ffi::can_read(path)
}

/// Embed EXIF Artist/Copyright/ImageDescription when branding is enabled. Called
/// after `strip_image()` so these are the only metadata that remain. Empty values
/// are left out. Mirrors `WriteCopyrightFields`.
fn write_copyright_fields(wand: &MagickWandGuard, branding: &BrandingConfig) -> Result<(), String> {
    if !branding.enabled || !branding.exif_copyright_enabled {
        return Ok(());
    }
    let fields = [
        (exif::TAG_IMAGE_DESCRIPTION, branding.exif_description.trim()),
        (exif::TAG_ARTIST, branding.exif_artist.trim()),
        (exif::TAG_COPYRIGHT, branding.exif_copyright.trim()),
    ];
    match exif::build(&fields) {
        Some(profile) => wand.set_image_profile("exif", &profile),
        None => Ok(()),
    }
}

/// Render a synthetic 640×400 sample image with branding applied, returning PNG
/// bytes and the problems of any overlay that could not be drawn. Used by the branding editor's live preview. Mirrors `RenderSamplePreview`
/// in C# (same #3a3f4b background, same dimensions, same branding pipeline).
pub fn render_sample_preview(branding: &BrandingConfig) -> Result<(Vec<u8>, Vec<String>), String> {
    init()?;
    let wand = MagickWandGuard::new()?;
    let bg = crate::engine::magick_ffi::PixelWandGuard::new()?;
    bg.set_color("#3a3f4b")?;
    wand.new_image(640, 400, &bg)?;

    // The editor previews the settings as they would apply once saved, when the
    // master switch is set from the individual features.
    let mut preview = branding.clone();
    preview.enabled = preview.any_enabled();
    let problems = branding_renderer::apply(&wand, &preview);

    wand.set_image_format("PNG")?;
    Ok((wand.get_image_blob()?, problems))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::WatermarkPosition;
    use std::fs;

    /// Needs libMagickWand-7 at runtime, like the program itself.
    #[test]
    fn png_with_alpha_converts_to_branded_jpeg() {
        init().expect("libMagickWand-7 must be installed to run the converter tests");
        let dir = std::env::temp_dir().join(format!("autoingest-conv-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let input = dir.join("in.png");
        let logo = dir.join("logo.png");
        let output = dir.join("out.jpg");
        image::RgbaImage::from_pixel(320, 200, image::Rgba([200, 30, 30, 128]))
            .save(&input)
            .unwrap();
        image::RgbaImage::from_pixel(40, 40, image::Rgba([0, 0, 255, 255]))
            .save(&logo)
            .unwrap();

        let branding = BrandingConfig {
            enabled: true,
            store_name: "TestStore".to_string(),
            text_watermark_enabled: true,
            logo_watermark_enabled: true,
            logo_path: logo.to_string_lossy().into_owned(),
            logo_position: WatermarkPosition::TopLeft,
            exif_copyright_enabled: true,
            exif_artist: "Test Artist".to_string(),
            exif_copyright: "(c) Test".to_string(),
            ..BrandingConfig::default()
        };
        let result = convert_to_jpg(&input, &output, 90, true, true, &branding);
        let bytes = fs::read(&output);
        let decoded = image::open(&output);
        let _ = fs::remove_dir_all(&dir);

        result.unwrap();
        let bytes = bytes.unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8], "not a JPEG");
        let img = decoded.unwrap().to_rgb8();
        assert_eq!(img.dimensions(), (320, 200));
        // Alpha was flattened onto white: a half-transparent red turns pink.
        let px = img.get_pixel(160, 100);
        assert!(px[0] > 200 && px[1] > 100 && px[2] > 100, "{:?}", px);
        // The logo sits top-left at full opacity×0.5: clearly blue there.
        let corner = img.get_pixel(12, 12);
        assert!(corner[2] > corner[0], "{:?}", corner);
        // The EXIF fields survive the strip.
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("Test Artist"), "Artist missing from EXIF");
        assert!(text.contains("(c) Test"), "Copyright missing from EXIF");
    }

    #[test]
    fn preview_renders_png() {
        init().expect("libMagickWand-7 must be installed to run the converter tests");
        let (png, problems) = render_sample_preview(&BrandingConfig::default()).unwrap();
        assert_eq!(&png[..4], b"\x89PNG");
        assert!(problems.is_empty());

        // The preview draws enabled overlays even before the master switch is saved,
        // and names the overlay it had to skip.
        let draft = BrandingConfig {
            store_name: "Shop".to_string(),
            text_watermark_enabled: true,
            logo_watermark_enabled: true,
            ..BrandingConfig::default()
        };
        let (with_text, problems) = render_sample_preview(&draft).unwrap();
        assert_ne!(with_text, png);
        assert_eq!(problems, vec!["logo: no logo file chosen".to_string()]);
    }
}
