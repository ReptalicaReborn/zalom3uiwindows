//! Zalỏ for Windows — Zero-WebView2 Native Rust (GPUI) Material 3 Expressive Desktop Entrypoint.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use single_instance::SingleInstance;
use zalom3ui_windows_lib::ui;

fn main() {
    // Initialize structured tracing logs.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    // Enforce single desktop instance so EmbeddedCore's local store is never locked twice.
    // Demo mode (`ZALO_DEMO`, sample data for UI work) uses its own data folder, so it may run
    // beside the real app or other demo windows.
    let demo = std::env::var_os("ZALO_DEMO").is_some_and(|v| !v.is_empty() && v != "0");
    let _instance = match (!demo).then(|| SingleInstance::new("com.zalom3ui.windows.single-instance")) {
        None => None,
        Some(res) => match res {
        Ok(inst) => {
            if !inst.is_single() {
                tracing::info!("Another Zalỏ instance is already running; exiting.");
                return;
            }
            Some(inst)
        }
        Err(err) => {
            tracing::warn!("SingleInstance check failed ({err}); continuing.");
            None
        }
        },
    };

    let start_minimized = std::env::args()
        .skip(1)
        .any(|arg| matches!(arg.as_str(), "--minimized" | "-m" | "--tray"));
    if start_minimized {
        tracing::info!("Starting Zalỏ minimized in Eco Tray (--minimized).");
    }

    // The backend (EmbeddedCore, relay server, HTTP, call media) runs on tokio. Entering the
    // runtime on the main thread lets code there call `tokio::spawn` directly, as it did under iced.
    let _tokio = ui::runtime::tokio_runtime().enter();

    gpui_kit::platform::application()
        .with_assets(ui::icons::AppAssets)
        // Closing the window can hide the app to the tray (eco tray mode); the app quits itself.
        .with_quit_mode(gpui_kit::QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui::launch_with_options(cx, start_minimized);
        });
}
