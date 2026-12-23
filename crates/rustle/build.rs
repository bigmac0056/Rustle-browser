fn main() {
    #[cfg(target_os = "macos")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/web_panels.m");
        cc::Build::new()
            .file("src/web_panels.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("web_panels");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
    }
}
