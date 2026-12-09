//! Windows: puts the program icon (and the file version from Cargo.toml) into `wifi-wabbit.exe`, so Explorer,
//! the taskbar and pinned shortcuts show it. Does nothing for other targets.
//!
//! The icon is cosmetic: if the resource compiler (`rc.exe` for MSVC, `windres` for GNU) cannot be found or
//! fails, the build goes on without it and says so as a warning, instead of failing.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/icon/generated/windows/wifi-wabbit.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../../assets/icon/generated/windows/wifi-wabbit.ico");
    if let Err(e) = res.compile() {
        println!("cargo:warning=wifi-wabbit.exe gets no icon and no version resource: {e}");
    }
}
