//! Zalỏ for Windows — Zero-WebView2 Native Rust Material 3 Expressive Desktop Entrypoint.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub use zalom3ui_windows_lib::backend;
pub use zalom3ui_windows_lib::models;
pub use zalom3ui_windows_lib::utils;

pub mod ui;

use iced::{window, Font, Size};
use single_instance::SingleInstance;

const WINDOW_ICON_PNG: &[u8] = include_bytes!("../icons/128x128.png");

fn load_window_icon() -> Option<window::Icon> {
    let img = image::load_from_memory(WINDOW_ICON_PNG).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    window::icon::from_rgba(img.into_raw(), w, h).ok()
}

fn main() -> iced::Result {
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

    iced::application(ui::ZaloApp::title, ui::ZaloApp::update, ui::ZaloApp::view)
        .theme(ui::ZaloApp::theme)
        .subscription(ui::ZaloApp::subscription)
        .window(window_settings)
        .default_font(Font::with_name("Fira Sans"))
        .run_with(ui::ZaloApp::boot)
}
