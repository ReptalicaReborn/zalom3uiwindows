fn main() {
    #[cfg(windows)]
    {
        let mut res = tauri_winres::WindowsResource::new();
        res.set_icon("icons/icon.ico");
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
    }
}
