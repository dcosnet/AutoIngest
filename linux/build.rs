// build.rs: pre-flight check that ImageMagick 7 (libMagickWand-7.Q16) is installed.
// The program loads it with dlopen at runtime and never links against it, so a
// missing library only produces a warning here; the program reports the exact
// missing library or symbol when it starts.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let candidates = [
        "/usr/lib/libMagickWand-7.Q16.so.10",
        "/usr/lib64/libMagickWand-7.Q16.so.10",
        "/usr/lib/x86_64-linux-gnu/libMagickWand-7.Q16.so.10",
    ];
    let found = candidates.iter().any(|p| std::path::Path::new(p).exists())
        || pkg_config::Config::new()
            .atleast_version("7.0.8")
            .cargo_metadata(false)
            .probe("MagickWand-7.Q16")
            .is_ok();
    if !found {
        println!("cargo:warning=ImageMagick 7 (libMagickWand-7.Q16.so.10) was not found.");
        println!("cargo:warning=Install ImageMagick 7 before running AutoIngest; conversions need it.");
    }
}
