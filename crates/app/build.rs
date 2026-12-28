fn main() {
    println!("cargo::rustc-check-cfg=cfg(sparkle)");
    println!("cargo::rerun-if-env-changed=AR_SPARKLE_DIR");
    println!("cargo::rerun-if-changed=src/updates.m");

    #[cfg(target_os = "macos")]
    {
        println!("cargo::rerun-if-changed=src/status_menu.m");
        cc::Build::new()
            .file("src/status_menu.m")
            .flag("-fobjc-arc")
            .compile("status_menu");
        println!("cargo::rustc-link-lib=framework=Carbon");
    }

    // Only the bundle script provides the verified framework. Plain cargo
    // builds and tests have no dependency on its dylib.
    #[cfg(target_os = "macos")]
    if let Ok(dir) = std::env::var("AR_SPARKLE_DIR") {
        cc::Build::new()
            .file("src/updates.m")
            .flag("-fobjc-arc")
            .flag(format!("-F{dir}"))
            .compile("updates");
        println!("cargo::rustc-cfg=sparkle");
        println!("cargo::rustc-link-search=framework={dir}");
        println!("cargo::rustc-link-lib=framework=Sparkle");
        println!("cargo::rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
    }
}
