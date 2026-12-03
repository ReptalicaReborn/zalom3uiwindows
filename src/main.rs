//! Zalỏ for Windows — Zero-WebView2 Native Rust Material 3 Expressive Desktop Entrypoint.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub use zalom3ui_windows_lib::backend;
pub use zalom3ui_windows_lib::models;
pub use zalom3ui_windows_lib::utils;

pub mod ui;

use iced::{window, Size};
use single_instance::SingleInstance;

const WINDOW_ICON_PNG: &[u8] = include_bytes!("../icons/128x128.png");

fn load_window_icon() -> Option<window::Icon> {
    let img = image::load_from_memory(WINDOW_ICON_PNG).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    window::icon::from_rgba(img.into_raw(), w, h).ok()
}

/// Picks how the window is drawn. Runs first in `main`, before any thread starts, because iced and
/// wgpu read these environment variables when the window is created. Variables the user already
/// set win.
///
/// - By default iced asks wgpu for every graphics API, so the GPU driver's Vulkan, Direct3D 12 and
///   OpenGL parts all load just to pick one, and wgpu picks Vulkan anyway. On an Intel laptop that
///   cost ~15 MB more at rest and ~70 MB more at startup than Vulkan alone, with more CPU; Direct3D 12
///   alone used over 400 MB. Without a Vulkan driver, iced falls back to software drawing.
/// - "Low memory mode" in Settings draws in software (tiny-skia): ~70 MB less than Vulkan, less CPU
///   at rest, about twice the CPU while the window redraws constantly.
fn configure_renderer() {
    if std::env::var_os("ICED_BACKEND").is_none() && low_memory_mode_enabled() {
        std::env::set_var("ICED_BACKEND", "tiny-skia");
    }
    // Measured on Windows only; elsewhere wgpu's own choice stands.
    #[cfg(windows)]
    if std::env::var_os("WGPU_BACKEND").is_none() {
        std::env::set_var("WGPU_BACKEND", "vulkan");
    }
}

/// Reads `softwareRendering` straight from `settings.json`, since the settings store isn't open yet.
fn low_memory_mode_enabled() -> bool {
    let path = backend::settings_store::resolve_app_root_dir().join("settings.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.get("softwareRendering").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

fn main() -> iced::Result {
    configure_renderer();

    // Initialize structured tracing logs.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    // Enforce single desktop instance so EmbeddedCore's local store is never locked twice.
    let _instance = match SingleInstance::new("com.zalom3ui.windows.single-instance") {
        Ok(inst) => {
            if !inst.is_single() {
                tracing::info!("Another Zalỏ instance is already running; exiting.");
                return Ok(());
            }
            Some(inst)
        }
        Err(err) => {
            tracing::warn!("SingleInstance check failed ({err}); continuing.");
            None
        }
    };

    let window_settings = window::Settings {
        size: Size::new(1180.0, 760.0),
        min_size: Some(Size::new(420.0, 520.0)),
        icon: load_window_icon(),
        exit_on_close_request: false,
        ..Default::default()
    };

    // Bundled Roboto (Regular/Medium/Bold/Italic), the font the Android app draws with.
    let mut app = iced::application(ui::ZaloApp::title, ui::ZaloApp::update, ui::ZaloApp::view)
        .theme(ui::ZaloApp::theme)
        .subscription(ui::ZaloApp::subscription)
        .window(window_settings);
    for bytes in ui::typography::ROBOTO_FONTS {
        app = app.font(bytes);
    }
    app.default_font(ui::typography::ROBOTO)
        .run_with(ui::ZaloApp::boot)
}
