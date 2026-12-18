fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=clipboard_bridge.m");
        cc::Build::new()
            .file("clipboard_bridge.m")
            .flag("-fobjc-arc")
            .compile("remotecraft_clipboard");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
    }
}
