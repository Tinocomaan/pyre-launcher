//! Embeds the Pyre icon and version metadata into the Windows executable, so
//! Explorer, the taskbar and Alt-Tab show the same art as the launcher window.
//! On macOS the icon and metadata live in the app bundle (`macos/Info.plist`,
//! `assets/icon.icns`), assembled by `macos/build-app.sh`.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=macos/Info.plist");

    // Build scripts run on the host, so check the target explicitly: a Windows
    // host cross-checking a macOS target must not try to compile a resource file.
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        #[cfg(windows)]
        {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/icon.ico");
            res.set("ProductName", "Pyre");
            res.set("FileDescription", "Pyre - Rust Minecraft launcher");
            res.set("OriginalFilename", "Pyre.exe");
            res.set("LegalCopyright", "Pyre contributors");
            if let Err(e) = res.compile() {
                println!("cargo:warning=could not embed the Windows icon: {e}");
            }
        }
    }
}
