//! Raw FFI bindings to MagickWand 7 (`libMagickWand-7.Q16.so.10` or its HDRI twin),
//! loaded at runtime via `libloading`.
//!
//! This is the same C library the .NET build uses (via `Magick.NET-Q16-AnyCPU`,
//! which is itself a P/Invoke wrapper around `libMagickWand-7.Q16.dll`). Same
//! functions, same parameters, same internal state → byte-for-byte identical
//! output JPGs.
//!
//! Implementation note: we intentionally `Box::leak` the `Library` handle so the
//! raw function pointers it gave us remain valid for the program's lifetime.
//! `MagickWandGenesis` is process-global anyway — there's never a reason to
//! unload the library.

use libloading::Library;
use once_cell::sync::OnceCell;
use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_uint, c_void};
use std::path::Path;
use std::sync::Mutex;

/// Opaque handle to a `MagickWand` instance (the C type is `MagickWand`).
pub type MagickWandPtr = *mut c_void;
/// Opaque handle to a `PixelWand` instance.
pub type PixelWandPtr = *mut c_void;
/// Opaque handle to a `DrawingWand` instance.
pub type DrawingWandPtr = *mut c_void;

// ImageMagick 7 enum values, checked against the 7.1.x headers
// (MagickCore/colorspace.h, image.h, composite.h, pixel.h, statistic.h).
// They differ from ImageMagick 6; this module supports 7 only.
pub const COLORSPACE_SRGB: c_uint = 23; // sRGBColorspace
pub const ALPHA_CHANNEL_REMOVE: c_uint = 12; // RemoveAlphaChannel
pub const INTERLACE_LINE: c_uint = 2; // LineInterlace
pub const COMPOSITE_OVER: c_uint = 54; // OverCompositeOp
pub const CHANNEL_ALPHA: c_uint = 0x10; // AlphaChannel
pub const EVALUATE_MULTIPLY: c_uint = 18; // MultiplyEvaluateOperator

/// Function-pointer table. All function pointers are raw `usize`s (transmuted to
/// the right type at each call site) because we hold them in a `'static` OnceCell
/// and `Symbol<'static>` would require a self-referential borrow.
struct MagickLib {
    new_wand: unsafe extern "C" fn() -> MagickWandPtr,
    destroy_wand: unsafe extern "C" fn(MagickWandPtr),
    read_image: unsafe extern "C" fn(MagickWandPtr, *const c_char) -> c_int,
    ping_image: unsafe extern "C" fn(MagickWandPtr, *const c_char) -> c_int,
    auto_orient: unsafe extern "C" fn(MagickWandPtr) -> c_int,
    transform_colorspace: unsafe extern "C" fn(MagickWandPtr, c_uint) -> c_int,
    set_image_alpha: unsafe extern "C" fn(MagickWandPtr, c_uint) -> c_int,
    strip_image: unsafe extern "C" fn(MagickWandPtr) -> c_int,
    set_image_profile: unsafe extern "C" fn(MagickWandPtr, *const c_char, *const c_void, usize) -> c_int,
    set_image_format: unsafe extern "C" fn(MagickWandPtr, *const c_char) -> c_int,
    set_compression_quality: unsafe extern "C" fn(MagickWandPtr, usize) -> c_int,
    set_interlace_scheme: unsafe extern "C" fn(MagickWandPtr, c_uint) -> c_int,
    set_option: unsafe extern "C" fn(MagickWandPtr, *const c_char, *const c_char) -> c_int,
    write_image: unsafe extern "C" fn(MagickWandPtr, *const c_char) -> c_int,
    get_image_width: unsafe extern "C" fn(MagickWandPtr) -> usize,
    get_image_height: unsafe extern "C" fn(MagickWandPtr) -> usize,
    scale_image: unsafe extern "C" fn(MagickWandPtr, usize, usize) -> c_int,
    composite_image: unsafe extern "C" fn(
        MagickWandPtr,
        MagickWandPtr,
        c_uint,
        c_int,
        isize,
        isize,
    ) -> c_int,
    new_image: unsafe extern "C" fn(MagickWandPtr, usize, usize, PixelWandPtr) -> c_int,
    evaluate_image: unsafe extern "C" fn(MagickWandPtr, c_uint, f64) -> c_int,
    set_image_channel_mask: unsafe extern "C" fn(MagickWandPtr, c_uint) -> c_uint,
    get_image_blob: unsafe extern "C" fn(MagickWandPtr, *mut usize) -> *const c_void,
    draw_image: unsafe extern "C" fn(MagickWandPtr, DrawingWandPtr) -> c_int,
    new_pixel_wand: unsafe extern "C" fn() -> PixelWandPtr,
    destroy_pixel_wand: unsafe extern "C" fn(PixelWandPtr),
    pixel_set_color: unsafe extern "C" fn(PixelWandPtr, *const c_char) -> c_int,
    pixel_set_alpha: unsafe extern "C" fn(PixelWandPtr, f64),
    new_drawing_wand: unsafe extern "C" fn() -> DrawingWandPtr,
    destroy_drawing_wand: unsafe extern "C" fn(DrawingWandPtr),
    draw_set_fill_color: unsafe extern "C" fn(DrawingWandPtr, PixelWandPtr),
    draw_set_font: unsafe extern "C" fn(DrawingWandPtr, *const c_char) -> c_int,
    draw_set_font_size: unsafe extern "C" fn(DrawingWandPtr, f64),
    draw_annotation: unsafe extern "C" fn(DrawingWandPtr, f64, f64, *const c_char),
    relinquish_memory: unsafe extern "C" fn(*const c_void),
    query_font_metrics: unsafe extern "C" fn(MagickWandPtr, DrawingWandPtr, *const c_char) -> *mut f64,
}

static LIB: OnceCell<Mutex<MagickLib>> = OnceCell::new();

/// One-time dlopen + symbol resolution. Safe to call repeatedly.
/// MagickWand 7 builds, most common first. Distributions that enable HDRI (Arch,
/// Fedora) ship the Q16HDRI name; every call made here passes doubles or `size_t`,
/// so both variants share this binding.
const MAGICK_WAND_LIBS: &[&str] = &[
    "libMagickWand-7.Q16.so.10",
    "libMagickWand-7.Q16HDRI.so.10",
    "libMagickWand-7.Q16.so",
    "libMagickWand-7.Q16HDRI.so",
];

pub fn init() -> Result<(), String> {
    if LIB.get().is_some() {
        return Ok(());
    }

    // SAFETY: loading MagickWand runs only its own initializers; dlopen itself is
    // thread-safe, and a second concurrent init simply loses the `LIB.set` race.
    let lib = MAGICK_WAND_LIBS
        .iter()
        .find_map(|name| unsafe { Library::new(name) }.ok())
        .ok_or_else(|| format!("ImageMagick 7 not found (tried {})", MAGICK_WAND_LIBS.join(", ")))?;

    // SAFETY: we keep `lib` alive forever (Box::leak). All symbol lookups below
    // return non-owning pointers into the leaked library's address space.
    let static_lib: &'static Library = Box::leak(Box::new(lib));

    unsafe {
        // Resolve each symbol and transmute to a bare function pointer (no lifetime).
        // `Symbol::into_raw` returns the underlying `unsafe extern "C" fn` value.
        let new_wand = *static_lib
            .get::<unsafe extern "C" fn() -> MagickWandPtr>(b"NewMagickWand\0")
            .map_err(|e| format!("sym NewMagickWand: {}", e))?
            .into_raw();
        let destroy_wand = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr)>(b"DestroyMagickWand\0")
            .map_err(|e| format!("sym DestroyMagickWand: {}", e))?
            .into_raw();
        let read_image = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, *const c_char) -> c_int>(b"MagickReadImage\0")
            .map_err(|e| format!("sym MagickReadImage: {}", e))?
            .into_raw();
        let ping_image = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, *const c_char) -> c_int>(b"MagickPingImage\0")
            .map_err(|e| format!("sym MagickPingImage: {}", e))?
            .into_raw();
        let auto_orient = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr) -> c_int>(b"MagickAutoOrientImage\0")
            .map_err(|e| format!("sym MagickAutoOrientImage: {}", e))?
            .into_raw();
        let transform_colorspace = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, c_uint) -> c_int>(
                b"MagickTransformImageColorspace\0",
            )
            .map_err(|e| format!("sym MagickTransformImageColorspace: {}", e))?
            .into_raw();
        let set_image_alpha = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, c_uint) -> c_int>(
                b"MagickSetImageAlphaChannel\0",
            )
            .map_err(|e| format!("sym MagickSetImageAlphaChannel: {}", e))?
            .into_raw();
        let strip_image = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr) -> c_int>(b"MagickStripImage\0")
            .map_err(|e| format!("sym MagickStripImage: {}", e))?
            .into_raw();
        let set_image_profile = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, *const c_char, *const c_void, usize) -> c_int>(
                b"MagickSetImageProfile\0",
            )
            .map_err(|e| format!("sym MagickSetImageProfile: {}", e))?
            .into_raw();
        let set_image_format = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, *const c_char) -> c_int>(
                b"MagickSetImageFormat\0",
            )
            .map_err(|e| format!("sym MagickSetImageFormat: {}", e))?
            .into_raw();
        let set_compression_quality = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, usize) -> c_int>(
                b"MagickSetImageCompressionQuality\0",
            )
            .map_err(|e| format!("sym MagickSetImageCompressionQuality: {}", e))?
            .into_raw();
        let set_interlace_scheme = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, c_uint) -> c_int>(
                b"MagickSetInterlaceScheme\0",
            )
            .map_err(|e| format!("sym MagickSetInterlaceScheme: {}", e))?
            .into_raw();
        let set_option = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, *const c_char, *const c_char) -> c_int>(
                b"MagickSetOption\0",
            )
            .map_err(|e| format!("sym MagickSetOption: {}", e))?
            .into_raw();
        let write_image = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, *const c_char) -> c_int>(
                b"MagickWriteImage\0",
            )
            .map_err(|e| format!("sym MagickWriteImage: {}", e))?
            .into_raw();
        let get_image_width = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr) -> usize>(b"MagickGetImageWidth\0")
            .map_err(|e| format!("sym MagickGetImageWidth: {}", e))?
            .into_raw();
        let get_image_height = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr) -> usize>(b"MagickGetImageHeight\0")
            .map_err(|e| format!("sym MagickGetImageHeight: {}", e))?
            .into_raw();
        let scale_image = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, usize, usize) -> c_int>(b"MagickScaleImage\0")
            .map_err(|e| format!("sym MagickScaleImage: {}", e))?
            .into_raw();
        let composite_image = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, MagickWandPtr, c_uint, c_int, isize, isize) -> c_int>(
                b"MagickCompositeImage\0",
            )
            .map_err(|e| format!("sym MagickCompositeImage: {}", e))?
            .into_raw();
        let new_image = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, usize, usize, PixelWandPtr) -> c_int>(
                b"MagickNewImage\0",
            )
            .map_err(|e| format!("sym MagickNewImage: {}", e))?
            .into_raw();
        let evaluate_image = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, c_uint, f64) -> c_int>(b"MagickEvaluateImage\0")
            .map_err(|e| format!("sym MagickEvaluateImage: {}", e))?
            .into_raw();
        let set_image_channel_mask = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, c_uint) -> c_uint>(b"MagickSetImageChannelMask\0")
            .map_err(|e| format!("sym MagickSetImageChannelMask: {}", e))?
            .into_raw();
        let get_image_blob = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, *mut usize) -> *const c_void>(
                b"MagickGetImageBlob\0",
            )
            .map_err(|e| format!("sym MagickGetImageBlob: {}", e))?
            .into_raw();
        let draw_image = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, DrawingWandPtr) -> c_int>(b"MagickDrawImage\0")
            .map_err(|e| format!("sym MagickDrawImage: {}", e))?
            .into_raw();
        let new_pixel_wand = *static_lib
            .get::<unsafe extern "C" fn() -> PixelWandPtr>(b"NewPixelWand\0")
            .map_err(|e| format!("sym NewPixelWand: {}", e))?
            .into_raw();
        let destroy_pixel_wand = *static_lib
            .get::<unsafe extern "C" fn(PixelWandPtr)>(b"DestroyPixelWand\0")
            .map_err(|e| format!("sym DestroyPixelWand: {}", e))?
            .into_raw();
        let pixel_set_color = *static_lib
            .get::<unsafe extern "C" fn(PixelWandPtr, *const c_char) -> c_int>(b"PixelSetColor\0")
            .map_err(|e| format!("sym PixelSetColor: {}", e))?
            .into_raw();
        let pixel_set_alpha = *static_lib
            .get::<unsafe extern "C" fn(PixelWandPtr, f64)>(b"PixelSetAlpha\0")
            .map_err(|e| format!("sym PixelSetAlpha: {}", e))?
            .into_raw();
        let new_drawing_wand = *static_lib
            .get::<unsafe extern "C" fn() -> DrawingWandPtr>(b"NewDrawingWand\0")
            .map_err(|e| format!("sym NewDrawingWand: {}", e))?
            .into_raw();
        let destroy_drawing_wand = *static_lib
            .get::<unsafe extern "C" fn(DrawingWandPtr)>(b"DestroyDrawingWand\0")
            .map_err(|e| format!("sym DestroyDrawingWand: {}", e))?
            .into_raw();
        let draw_set_fill_color = *static_lib
            .get::<unsafe extern "C" fn(DrawingWandPtr, PixelWandPtr)>(b"DrawSetFillColor\0")
            .map_err(|e| format!("sym DrawSetFillColor: {}", e))?
            .into_raw();
        let draw_set_font = *static_lib
            .get::<unsafe extern "C" fn(DrawingWandPtr, *const c_char) -> c_int>(b"DrawSetFont\0")
            .map_err(|e| format!("sym DrawSetFont: {}", e))?
            .into_raw();
        let draw_set_font_size = *static_lib
            .get::<unsafe extern "C" fn(DrawingWandPtr, f64)>(b"DrawSetFontSize\0")
            .map_err(|e| format!("sym DrawSetFontSize: {}", e))?
            .into_raw();
        let draw_annotation = *static_lib
            .get::<unsafe extern "C" fn(DrawingWandPtr, f64, f64, *const c_char)>(b"DrawAnnotation\0")
            .map_err(|e| format!("sym DrawAnnotation: {}", e))?
            .into_raw();
        let relinquish_memory = *static_lib
            .get::<unsafe extern "C" fn(*const c_void)>(b"MagickRelinquishMemory\0")
            .map_err(|e| format!("sym MagickRelinquishMemory: {}", e))?
            .into_raw();
        let query_font_metrics = *static_lib
            .get::<unsafe extern "C" fn(MagickWandPtr, DrawingWandPtr, *const c_char) -> *mut f64>(
                b"MagickQueryFontMetrics\0",
            )
            .map_err(|e| format!("sym MagickQueryFontMetrics: {}", e))?
            .into_raw();
        let genesis = *static_lib
            .get::<unsafe extern "C" fn()>(b"MagickWandGenesis\0")
            .map_err(|e| format!("sym MagickWandGenesis: {}", e))?
            .into_raw();

        // MagickWandGenesis — process-global init. Idempotent in practice.
        genesis();

        let magick = MagickLib {
            new_wand,
            destroy_wand,
            read_image,
            ping_image,
            auto_orient,
            transform_colorspace,
            set_image_alpha,
            strip_image,
            set_image_profile,
            set_image_format,
            set_compression_quality,
            set_interlace_scheme,
            set_option,
            write_image,
            get_image_width,
            get_image_height,
            scale_image,
            composite_image,
            new_image,
            evaluate_image,
            set_image_channel_mask,
            get_image_blob,
            draw_image,
            new_pixel_wand,
            destroy_pixel_wand,
            pixel_set_color,
            pixel_set_alpha,
            new_drawing_wand,
            destroy_drawing_wand,
            draw_set_fill_color,
            draw_set_font,
            draw_set_font_size,
            draw_annotation,
            relinquish_memory,
            query_font_metrics,
        };
        let _ = LIB.set(Mutex::new(magick));
    }

    Ok(())
}

/// A guard around a `MagickWand` pointer that calls `DestroyMagickWand` on drop.
pub struct MagickWandGuard {
    ptr: MagickWandPtr,
}

impl MagickWandGuard {
    pub fn new() -> Result<Self, String> {
        init()?;
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let ptr = unsafe { (lib.new_wand)() };
        if ptr.is_null() {
            return Err("NewMagickWand returned NULL".to_string());
        }
        Ok(Self { ptr })
    }

    pub fn ptr(&self) -> MagickWandPtr {
        self.ptr
    }

    pub fn read_image(&self, path: &str) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let c = CString::new(path).map_err(|e| format!("path cstring: {}", e))?;
        let ok = unsafe { (lib.read_image)(self.ptr, c.as_ptr()) };
        if ok == 0 {
            Err(format!("MagickReadImage failed for {}", path))
        } else {
            Ok(())
        }
    }

    pub fn ping_image(&self, path: &str) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let c = CString::new(path).map_err(|e| format!("path cstring: {}", e))?;
        let ok = unsafe { (lib.ping_image)(self.ptr, c.as_ptr()) };
        if ok == 0 {
            Err(format!("MagickPingImage failed for {}", path))
        } else {
            Ok(())
        }
    }

    pub fn auto_orient(&self) {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        unsafe { (lib.auto_orient)(self.ptr); }
    }

    pub fn transform_colorspace_srgb(&self) {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        unsafe { (lib.transform_colorspace)(self.ptr, COLORSPACE_SRGB); }
    }

    pub fn set_image_alpha_remove(&self) {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        unsafe { (lib.set_image_alpha)(self.ptr, ALPHA_CHANNEL_REMOVE); }
    }

    pub fn strip_image(&self) {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        unsafe { (lib.strip_image)(self.ptr); }
    }

    /// Attaches a named profile (e.g. "exif") that the encoder writes out.
    pub fn set_image_profile(&self, name: &str, data: &[u8]) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let n = CString::new(name).map_err(|e| format!("name cstring: {}", e))?;
        let ok = unsafe { (lib.set_image_profile)(self.ptr, n.as_ptr(), data.as_ptr().cast(), data.len()) };
        if ok == 0 {
            Err(format!("MagickSetImageProfile({}) failed", name))
        } else {
            Ok(())
        }
    }

    pub fn set_image_format(&self, fmt: &str) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let c = CString::new(fmt).map_err(|e| format!("format cstring: {}", e))?;
        let ok = unsafe { (lib.set_image_format)(self.ptr, c.as_ptr()) };
        if ok == 0 {
            Err(format!("MagickSetImageFormat({}) failed", fmt))
        } else {
            Ok(())
        }
    }

    pub fn set_compression_quality(&self, q: u32) {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        unsafe { (lib.set_compression_quality)(self.ptr, q.min(100) as usize); }
    }

    pub fn set_interlace_line(&self) {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        unsafe { (lib.set_interlace_scheme)(self.ptr, INTERLACE_LINE); }
    }

    pub fn set_option(&self, key: &str, value: &str) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let k = CString::new(key).map_err(|e| format!("key cstring: {}", e))?;
        let v = CString::new(value).map_err(|e| format!("value cstring: {}", e))?;
        let ok = unsafe { (lib.set_option)(self.ptr, k.as_ptr(), v.as_ptr()) };
        if ok == 0 {
            Err(format!("MagickSetOption({}={}) failed", key, value))
        } else {
            Ok(())
        }
    }

    pub fn write_image(&self, path: &str) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let c = CString::new(path).map_err(|e| format!("path cstring: {}", e))?;
        let ok = unsafe { (lib.write_image)(self.ptr, c.as_ptr()) };
        if ok == 0 {
            Err(format!("MagickWriteImage({}) failed", path))
        } else {
            Ok(())
        }
    }

    pub fn get_image_width(&self) -> u32 {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        u32::try_from(unsafe { (lib.get_image_width)(self.ptr) }).unwrap_or(u32::MAX)
    }

    pub fn get_image_height(&self) -> u32 {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        u32::try_from(unsafe { (lib.get_image_height)(self.ptr) }).unwrap_or(u32::MAX)
    }

    pub fn scale_image(&self, w: u32, h: u32) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let ok = unsafe { (lib.scale_image)(self.ptr, w as usize, h as usize) };
        if ok == 0 {
            Err("MagickScaleImage failed".to_string())
        } else {
            Ok(())
        }
    }

    pub fn composite_image_over(&self, source: &MagickWandGuard, x: isize, y: isize) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let ok = unsafe {
            (lib.composite_image)(self.ptr, source.ptr, COMPOSITE_OVER, 1, x, y)
        };
        if ok == 0 {
            Err("MagickCompositeImage failed".to_string())
        } else {
            Ok(())
        }
    }

    pub fn new_image(&self, w: u32, h: u32, bg: &PixelWandGuard) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let ok = unsafe { (lib.new_image)(self.ptr, w as usize, h as usize, bg.ptr()) };
        if ok == 0 {
            Err("MagickNewImage failed".to_string())
        } else {
            Ok(())
        }
    }

    pub fn evaluate_alpha_multiply(&self, frac: f64) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        // IM7: restrict the operation to the alpha channel through the channel
        // mask, evaluate, then put the previous mask back.
        let ok = unsafe {
            let previous = (lib.set_image_channel_mask)(self.ptr, CHANNEL_ALPHA);
            let ok = (lib.evaluate_image)(self.ptr, EVALUATE_MULTIPLY, frac);
            (lib.set_image_channel_mask)(self.ptr, previous);
            ok
        };
        if ok == 0 {
            Err("MagickEvaluateImage(alpha, multiply) failed".to_string())
        } else {
            Ok(())
        }
    }

    /// Get the image as a PNG/JPEG/etc. blob in memory. `format` is set via
    /// `set_image_format` first.
    pub fn get_image_blob(&self) -> Result<Vec<u8>, String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let mut len: usize = 0;
        let ptr = unsafe { (lib.get_image_blob)(self.ptr, &mut len) };
        if ptr.is_null() || len == 0 {
            return Err("MagickGetImageBlob returned NULL".to_string());
        }
        let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) }.to_vec();
        unsafe { (lib.relinquish_memory)(ptr) };
        Ok(bytes)
    }

    /// Width, height and ascent of `text` as `dw` would draw it on this image.
    /// `None` when ImageMagick cannot measure it (no usable font).
    pub fn text_metrics(&self, dw: &DrawingWandGuard, text: &str) -> Option<TextMetrics> {
        let lib = LIB.get()?;
        let lib = lib.lock().unwrap_or_else(|e| e.into_inner());
        let c = CString::new(text).ok()?;
        // SAFETY: valid wands; the returned array of 13 doubles is freed below.
        unsafe {
            let m = (lib.query_font_metrics)(self.ptr, dw.ptr(), c.as_ptr());
            if m.is_null() {
                return None;
            }
            // Layout: 2 = ascender, 4 = text width, 5 = text height.
            let metrics = TextMetrics {
                ascent: *m.add(2),
                width: *m.add(4),
                height: *m.add(5),
            };
            (lib.relinquish_memory)(m as *const c_void);
            Some(metrics).filter(|t| t.width > 0.0 && t.height > 0.0)
        }
    }

    pub fn draw_image(&self, dw: &DrawingWandGuard) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let ok = unsafe { (lib.draw_image)(self.ptr, dw.ptr()) };
        if ok == 0 {
            Err("MagickDrawImage failed".to_string())
        } else {
            Ok(())
        }
    }
}

impl Drop for MagickWandGuard {
    fn drop(&mut self) {
        if let Some(lib_cell) = LIB.get() {
            let lib = lib_cell.lock().unwrap();
            unsafe { (lib.destroy_wand)(self.ptr); }
        }
    }
}

/// Guard around a `PixelWand`.
pub struct PixelWandGuard {
    ptr: PixelWandPtr,
}

impl PixelWandGuard {
    pub fn new() -> Result<Self, String> {
        init()?;
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let ptr = unsafe { (lib.new_pixel_wand)() };
        if ptr.is_null() {
            return Err("NewPixelWand returned NULL".to_string());
        }
        Ok(Self { ptr })
    }

    pub fn ptr(&self) -> PixelWandPtr {
        self.ptr
    }

    pub fn set_color(&self, color: &str) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let c = CString::new(color).map_err(|e| format!("color cstring: {}", e))?;
        let ok = unsafe { (lib.pixel_set_color)(self.ptr, c.as_ptr()) };
        if ok == 0 {
            Err(format!("PixelSetColor({}) failed", color))
        } else {
            Ok(())
        }
    }

    pub fn set_alpha(&self, alpha: f64) {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        unsafe { (lib.pixel_set_alpha)(self.ptr, alpha); }
    }
}

impl Drop for PixelWandGuard {
    fn drop(&mut self) {
        if let Some(lib_cell) = LIB.get() {
            let lib = lib_cell.lock().unwrap();
            unsafe { (lib.destroy_pixel_wand)(self.ptr); }
        }
    }
}

/// Guard around a `DrawingWand` for text rendering.
/// Measured size of a line of text, in pixels.
#[derive(Copy, Clone, Debug)]
pub struct TextMetrics {
    pub width: f64,
    pub height: f64,
    pub ascent: f64,
}

pub struct DrawingWandGuard {
    ptr: DrawingWandPtr,
}

impl DrawingWandGuard {
    pub fn new() -> Result<Self, String> {
        init()?;
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let ptr = unsafe { (lib.new_drawing_wand)() };
        if ptr.is_null() {
            return Err("NewDrawingWand returned NULL".to_string());
        }
        Ok(Self { ptr })
    }

    pub fn ptr(&self) -> DrawingWandPtr {
        self.ptr
    }

    pub fn set_fill_color(&self, pw: &PixelWandGuard) {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        unsafe { (lib.draw_set_fill_color)(self.ptr, pw.ptr()); }
    }

    pub fn set_font(&self, font: &str) -> Result<(), String> {
        let lib = LIB.get().ok_or("magick lib not initialized")?;
        let lib = lib.lock().unwrap();
        let c = CString::new(font).map_err(|e| format!("font cstring: {}", e))?;
        let ok = unsafe { (lib.draw_set_font)(self.ptr, c.as_ptr()) };
        if ok == 0 {
            Err(format!("DrawSetFont({}) failed", font))
        } else {
            Ok(())
        }
    }

    pub fn set_font_size(&self, size: f64) {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        unsafe { (lib.draw_set_font_size)(self.ptr, size); }
    }

    pub fn annotation(&self, x: f64, y: f64, text: &str) {
        let lib = LIB.get().expect("magick lib not initialized");
        let lib = lib.lock().unwrap();
        let c = CString::new(text).unwrap_or_default();
        unsafe { (lib.draw_annotation)(self.ptr, x, y, c.as_ptr()); }
    }
}

impl Drop for DrawingWandGuard {
    fn drop(&mut self) {
        if let Some(lib_cell) = LIB.get() {
            let lib = lib_cell.lock().unwrap();
            unsafe { (lib.destroy_drawing_wand)(self.ptr); }
        }
    }
}

/// True if the file at `path` can be decoded. Uses `MagickPingImage` which reads
/// only the header. Mirrors `ImageConverter.CanRead` from the C# build.
pub fn can_read(path: &Path) -> bool {
    let wand = match MagickWandGuard::new() {
        Ok(w) => w,
        Err(_) => return false,
    };
    wand.ping_image(path.to_str().unwrap_or("")).is_ok()
}
