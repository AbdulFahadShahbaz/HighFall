//! Embeds app.manifest (ComCtl32 v6, PerMonitorV2, asInvoker) into
//! freefall-app.exe with the MSVC linker. No resource compiler and no build
//! crate. Checked through the target, not the host, so a cross check from
//! another OS does nothing.

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=build.rs");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || env != "msvc" {
        return;
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let manifest = std::path::Path::new(&dir).join("app.manifest");
    println!("cargo:rustc-link-arg-bin=freefall-app=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=freefall-app=/MANIFESTINPUT:{}",
        manifest.display()
    );
}
