fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=resources/windows.rc");
        println!("cargo:rerun-if-changed=resources/AppIcon.ico");
        embed_resource::compile_for("resources/windows.rc", ["audio-recorder"], embed_resource::NONE)
            .manifest_required()
            .expect("compile the Windows app icon");
    }

    println!("cargo::rustc-check-cfg=cfg(sparkle)");
    println!("cargo::rerun-if-env-changed=AR_SPARKLE_DIR");
    println!("cargo::rerun-if-changed=src/updates.m");

    #[cfg(target_os = "macos")]
    {
        println!("cargo::rerun-if-changed=src/vst/dock.m");
        cc::Build::new()
            .file("src/vst/dock.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("vst_dock");
        println!("cargo::rerun-if-changed=src/background/mac_login.m");
        cc::Build::new()
            .file("src/background/mac_login.m")
            .flag("-fobjc-arc")
            .compile("mac_login");
        println!("cargo::rustc-link-lib=framework=ServiceManagement");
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
        // The separate VST3 host has no updater or framework search path.
        println!("cargo::rustc-link-arg-bin=audio-recorder=-Wl,-framework,Sparkle");
        println!("cargo::rustc-link-arg-bin=audio-recorder=-Wl,-rpath,@executable_path/../Frameworks");
    }
}
