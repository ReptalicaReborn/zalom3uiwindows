//! Native OS system tray integration via `tray-icon` (Zero WebView2 / Zero Tauri).

use std::time::Duration;

use tokio::sync::broadcast;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::backend::BackendEvent;

const TRAY_ICON_PNG: &[u8] = include_bytes!("../../icons/32x32.png");

const MENU_ID_OPEN: &str = "zalo-tray-open";
const MENU_ID_PAUSE: &str = "zalo-tray-pause";
const MENU_ID_QUIT: &str = "zalo-tray-quit";

/// Backstop for tray Quit. The UI's normal quit (flush core, exit event loop) finishes well
/// under a second; this only fires if that never happens, e.g. the Quit message is lost or
/// the UI is stalled while hidden to the tray.
const TRAY_QUIT_DEADLINE: Duration = Duration::from_secs(10);

/// Force-ends the process after `delay` if it is still running by then, so a stuck shutdown
/// can never leave a windowless `zalom3ui-windows.exe` behind.
pub fn spawn_exit_watchdog(delay: Duration) {
    let _ = std::thread::Builder::new()
        .name("zalo-exit-watchdog".to_string())
        .spawn(move || {
            std::thread::sleep(delay);
            tracing::warn!("Shutdown did not finish within {delay:?}; forcing process exit");
            std::process::exit(0);
        });
}

/// User commands triggered from the OS system tray icon or context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    TogglePause,
    Quit,
}

/// Handle keeping the OS system tray icon alive until dropped.
pub struct TrayHandle {
    icon: TrayIcon,
}

impl TrayHandle {
    /// Updates the system tray tooltip (supported on Windows / macOS).
    pub fn set_tooltip(&self, tooltip: &str) {
        let _ = self.icon.set_tooltip(Some(tooltip));
    }
}

fn load_embedded_tray_icon() -> Result<Icon, String> {
    let img = image::load_from_memory(TRAY_ICON_PNG)
        .map_err(|e| format!("Failed to decode embedded tray icon PNG: {e}"))?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Icon::from_rgba(img.into_raw(), width, height)
        .map_err(|e| format!("Failed to build tray icon from RGBA: {e}"))
}

/// Initializes the native system tray icon and forwards menu/click actions into `event_tx`.
///
/// Gracefully returns `None` on headless Linux / CI environments where no display server
/// or AppIndicator runtime is available.
pub fn spawn_system_tray(event_tx: broadcast::Sender<BackendEvent>) -> Option<TrayHandle> {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            tracing::info!("Headless Linux detected; skipping system tray initialization");
            return None;
        }
    }

    let icon = match load_embedded_tray_icon() {
        Ok(i) => i,
        Err(err) => {
            tracing::warn!("{err}");
            return None;
        }
    };

    let build_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let menu = Menu::new();
        let item_open = MenuItem::with_id(MENU_ID_OPEN, "Open Zalỏ", true, None);
        let item_pause = MenuItem::with_id(MENU_ID_PAUSE, "Pause / Resume", true, None);
        let sep = PredefinedMenuItem::separator();
        let item_quit = MenuItem::with_id(MENU_ID_QUIT, "Quit", true, None);

        let _ = menu.append(&item_open);
        let _ = menu.append(&item_pause);
        let _ = menu.append(&sep);
        let _ = menu.append(&item_quit);

        TrayIconBuilder::new()
            .with_tooltip("Zalỏ")
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .build()
    }));

    let tray_icon = match build_res {
        Ok(Ok(icon)) => icon,
        Ok(Err(err)) => {
            tracing::warn!("System tray unavailable: {err}");
            return None;
        }
        Err(_) => {
            tracing::warn!("System tray initialization panicked (headless/no GTK loop); continuing without tray");
            return None;
        }
    };

    let menu_tx = event_tx.clone();
    MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
        let cmd = match ev.id.0.as_str() {
            MENU_ID_OPEN => Some(TrayCommand::ShowWindow),
            MENU_ID_PAUSE => Some(TrayCommand::TogglePause),
            MENU_ID_QUIT => Some(TrayCommand::Quit),
            _ => None,
        };
        if let Some(cmd) = cmd {
            if cmd == TrayCommand::Quit {
                // This handler runs on the OS message loop, outside iced's message pipeline,
                // so the process still ends even if the Quit sent below is never handled.
                spawn_exit_watchdog(TRAY_QUIT_DEADLINE);
            }
            let _ = menu_tx.send(BackendEvent::TrayAction(cmd));
        }
    }));

    let click_tx = event_tx;
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
        match ev {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => {
                let _ = click_tx.send(BackendEvent::TrayAction(TrayCommand::ShowWindow));
            }
            _ => {}
        }
    }));

    Some(TrayHandle { icon: tray_icon })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_tray_icon_decodes_cleanly() {
        let icon = load_embedded_tray_icon();
        assert!(icon.is_ok());
    }
}
