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
        if let Err(e) = res.compile() {
            println!("cargo:warning=Failed to embed Windows icon resource: {e}");
        }
    }
}
