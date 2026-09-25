//! Compile doomgeneric and GOM's front end for it into one static library.

fn main() {
    let dir = std::path::Path::new("c");
    let mut build = cc::Build::new();
    for entry in std::fs::read_dir(dir).expect("doom/c is missing") {
        let path = entry.expect("reading doom/c").path();
        if path.extension().is_some_and(|e| e == "c") {
            println!("cargo:rerun-if-changed={}", path.display());
            build.file(&path);
        }
    }
    println!("cargo:rerun-if-changed=c");
    build
        .include(dir)
        .define("NORMALUNIX", None)
        .define("LINUX", None)
        .define("_DEFAULT_SOURCE", None)
        .opt_level(2)
        // Thirty-year-old C, compiled as it is. Its warnings are upstream's.
        .warnings(false)
        .flag_if_supported("-fcommon")
        .flag_if_supported("-fno-strict-aliasing")
        .flag_if_supported("-w")
        .compile("doom");
    println!("cargo:rustc-link-lib=m");
}
