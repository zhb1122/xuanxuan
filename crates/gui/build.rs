fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let assets = std::path::Path::new(&manifest).join("../../assets");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let obj = out.join("icon_res.o");
    println!("cargo:rerun-if-changed={}", assets.join("icon.ico").display());
    println!("cargo:rerun-if-changed={}", assets.join("icon.rc").display());
    match std::process::Command::new("windres")
        .current_dir(&assets)
        .arg("icon.rc")
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&obj)
        .status()
    {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bins={}", obj.display());
        }
        Ok(status) => println!("cargo:warning=windres exited with {status}; icon not embedded"),
        Err(err) => println!("cargo:warning=windres not found ({err}); icon not embedded"),
    }
}
