//! System tray icon, context menu, and Eco Tray Mode window lifecycle.
//!
//! In Eco Tray Mode, closing the main window destroys the WebView2 instance
//! completely so idle RAM drops to ~15–25 MB while the Rust `EmbeddedCore`,
//! background event loop, scheduler, and optional Android Relay remain resident.
//! Clicking the tray icon, receiving an incoming call, or launching a second
//! instance recreates the `main` window seamlessly.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, Wry};
use zalo_server::embedded::Body;

use crate::core_manager::CoreManager;

pub const TRAY_ID: &str = "zalo-tray";
const MENU_OPEN: &str = "tray_open";
const MENU_STATUS: &str = "tray_status";
const MENU_PAUSE: &str = "tray_pause";
const MENU_QUIT: &str = "tray_quit";

static TRAY_ICON_PNG: &[u8] = include_bytes!("../icons/32x32.png");

/// Shared tray state managed by Tauri.
pub struct TrayState {
    quit_requested: AtomicBool,
    paused: AtomicBool,
    status_item: Mutex<Option<MenuItem<Wry>>>,
    pause_item: Mutex<Option<MenuItem<Wry>>>,
}

impl TrayState {
    pub fn new() -> Self {
        Self {
            quit_requested: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            status_item: Mutex::new(None),
            pause_item: Mutex::new(None),
        }
    }

    pub fn is_quit_requested(&self) -> bool {
        self.quit_requested.load(Ordering::Acquire)
    }

    pub fn request_quit(&self) {
        self.quit_requested.store(true, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
        if let Ok(guard) = self.pause_item.lock() {
            if let Some(ref item) = *guard {
                let label = if paused {
                    "Resume Notifications & Sync"
                } else {
                    "Pause Notifications & Sync"
                };
                let _ = item.set_text(label);
            }
        }
    }

    pub fn set_status_text(&self, text: &str) {
        if let Ok(guard) = self.status_item.lock() {
            if let Some(ref item) = *guard {
                let _ = item.set_text(text);
            }
        }
    }
}

impl Default for TrayState {
    fn default() -> Self {
        Self::new()
    }
}

/// Initializes the system tray icon and menu on application startup.
pub fn setup_tray(app: &AppHandle, core_mgr: Arc<CoreManager>) -> Result<(), String> {
    let tray_state = app.state::<Arc<TrayState>>();

    let open_item = MenuItem::with_id(app, MENU_OPEN, "Open Zalỏ", true, None::<&str>)
        .map_err(|e| format!("Failed to create Open menu item: {e}"))?;
    let status_item =
        MenuItem::with_id(app, MENU_STATUS, "Status: Starting...", false, None::<&str>)
            .map_err(|e| format!("Failed to create Status menu item: {e}"))?;
    let pause_item = MenuItem::with_id(
        app,
        MENU_PAUSE,
        "Pause Notifications & Sync",
        true,
        None::<&str>,
    )
    .map_err(|e| format!("Failed to create Pause menu item: {e}"))?;
    let sep1 = PredefinedMenuItem::separator(app)
        .map_err(|e| format!("Failed to create menu separator: {e}"))?;
    let sep2 = PredefinedMenuItem::separator(app)
        .map_err(|e| format!("Failed to create menu separator: {e}"))?;
    let quit_item = MenuItem::with_id(app, MENU_QUIT, "Quit Zalỏ", true, None::<&str>)
        .map_err(|e| format!("Failed to create Quit menu item: {e}"))?;

    if let Ok(mut guard) = tray_state.status_item.lock() {
        *guard = Some(status_item.clone());
    }
    if let Ok(mut guard) = tray_state.pause_item.lock() {
        *guard = Some(pause_item.clone());
    }

    let menu = Menu::with_items(
        app,
        &[&open_item, &sep1, &status_item, &pause_item, &sep2, &quit_item],
    )
    .map_err(|e| format!("Failed to build tray menu: {e}"))?;

    let icon = Image::from_bytes(TRAY_ICON_PNG)
        .map_err(|e| format!("Failed to decode tray icon PNG: {e}"))?;

    let core_for_menu = Arc::clone(&core_mgr);
    let _tray = TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("Zalỏ")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            MENU_OPEN => {
                open_or_recreate_main_window(app);
            }
            MENU_PAUSE => {
                let tray_state = app.state::<Arc<TrayState>>();
                let next_paused = !tray_state.is_paused();
                tray_state.set_paused(next_paused);
                let core = Arc::clone(&core_for_menu);
                let path = if next_paused {
                    "/api/listener/pause"
                } else {
                    "/api/listener/resume"
                };
                tauri::async_runtime::spawn(async move {
                    let _ = core.request("POST", path, None, Body::new()).await;
                });
            }
            MENU_QUIT => {
                let tray_state = app.state::<Arc<TrayState>>();
                tray_state.request_quit();
                let _ = core_for_menu.stop();
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open_or_recreate_main_window(tray.app_handle());
            }
        })
        .build(app)
        .map_err(|e| format!("Failed to build system tray: {e}"))?;

    Ok(())
}

/// Shows and focuses the `main` window if it exists, or recreates it (Eco Tray wake).
pub fn open_or_recreate_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        return;
    }

    match WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Zalỏ")
        .inner_size(1180.0, 760.0)
        .min_inner_size(720.0, 520.0)
        .resizable(true)
        .center()
        .build()
    {
        Ok(win) => {
            let _ = win.show();
            let _ = win.set_focus();
        }
        Err(e) => {
            tracing::error!("Failed to recreate main window: {e}");
        }
    }
}

/// Returns `true` if the `main` window currently exists, is visible, and holds OS focus.
pub fn is_main_window_focused(app: &AppHandle) -> bool {
    let Some(win) = app.get_webview_window("main") else {
        return false;
    };
    let visible = win.is_visible().unwrap_or(false);
    let focused = win.is_focused().unwrap_or(false);
    visible && focused
}

/// Updates the tray tooltip and status menu item text.
pub fn update_tray_status(app: &AppHandle, state: &str, unread: usize) {
    let human_state = match state {
        "ready" => "Connected",
        "logging_in" => "Connecting...",
        "qr" => "Waiting for QR login",
        "logged_out" => "Signed out",
        "reconnecting" => "Reconnecting...",
        "paused" => "Paused",
        other => other,
    };

    let status_line = if unread > 0 {
        format!("Status: {human_state} · {unread} unread")
    } else {
        format!("Status: {human_state}")
    };

    let tooltip = if unread > 0 {
        format!("Zalỏ ({unread} unread) — {human_state}")
    } else {
        format!("Zalỏ — {human_state}")
    };

    if let Some(tray_state) = app.try_state::<Arc<TrayState>>() {
        tray_state.set_status_text(&status_line);
    }
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(&tooltip));
    }
}
