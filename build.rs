fn main() {
    #[cfg(windows)]
    {
        let mut res = tauri_winres::WindowsResource::new();
        // GPUI takes the icon of its windows from the resource with this id.
        res.set_icon_with_id("icons/icon.ico", "1");
        res.set("ProductName", "Zalỏ");
        res.set(
            "FileDescription",
            "Zalỏ for Windows — Material 3 Expressive Desktop Client",
        );
        res.set("CompanyName", "ReptalicaReborn");
        res.set("OriginalFilename", "zalom3ui-windows.exe");
        res.set("LegalCopyright", "Copyright © ReptalicaReborn");
        // GPUI embeds the application manifest itself (asInvoker, PerMonitorV2 DPI awareness,
        // Common Controls v6), so only the icon and version info are added here.
        if let Err(e) = res.compile() {
            println!("cargo:warning=Failed to embed Windows resource/manifest: {e}");
        }

        // Phase 4 (2-process daemon commit-size optimization):
        // Delay-load GPU & DirectWrite DLLs on the main binary so the headless `--daemon`
        // process never maps d3d11/dxgi/dcomp/dwrite or initializes vendor GPU driver heaps.
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_env == "msvc" {
            println!("cargo:rustc-link-arg-bin=zalom3ui-windows=delayimp.lib");
            for dll in [
                "d3d11.dll",
                "dxgi.dll",
                "dcomp.dll",
                "dwrite.dll",
                "mfplat.dll",
                "mf.dll",
                "mfreadwrite.dll",
            ] {
                println!("cargo:rustc-link-arg-bin=zalom3ui-windows=/DELAYLOAD:{dll}");
            }
        }
    }
}
