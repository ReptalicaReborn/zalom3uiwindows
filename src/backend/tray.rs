//! Native OS system tray integration via `tray-icon` on Windows/macOS and `ksni`
//! (StatusNotifierItem over D-Bus, no GTK) on Linux (Zero WebView2 / Zero Tauri).
//!
//! Renders a dynamic unread badge (Material Red circle/pill with crisp pixel digits) directly
//! onto the 32×32 RGBA tray icon and updates the tooltip whenever unread counts or connection
//! state change, deduplicating OS icon updates so idle ticks allocate nothing.

#[cfg(not(target_os = "linux"))]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(target_os = "linux"))]
use std::sync::Mutex;
use std::time::Duration;

#[cfg(not(target_os = "linux"))]
use tokio::sync::broadcast;
#[cfg(not(target_os = "linux"))]
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
#[cfg(not(target_os = "linux"))]
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[cfg(not(target_os = "linux"))]
use crate::backend::BackendEvent;

const TRAY_ICON_PNG: &[u8] = include_bytes!("../../icons/32x32.png");

#[cfg(not(target_os = "linux"))]
const MENU_ID_OPEN: &str = "zalo-tray-open";
#[cfg(not(target_os = "linux"))]
const MENU_ID_PAUSE: &str = "zalo-tray-pause";
#[cfg(not(target_os = "linux"))]
const MENU_ID_QUIT: &str = "zalo-tray-quit";

/// Backstop for tray Quit. The UI's normal quit (flush core, exit event loop) finishes well
/// under a second; this only fires if that never happens, e.g. the Quit message is lost or
/// the UI is stalled while hidden to the tray.
const TRAY_QUIT_DEADLINE: Duration = Duration::from_secs(10);

/// Force-ends the process after `delay` if it is still running by then, so a stuck shutdown
/// can never leave a windowless `zalom3ui-windows.exe` behind.
pub fn spawn_exit_watchdog(delay: Duration) {
    if cfg!(test) {
        return;
    }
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

/// Handle keeping the OS system tray icon alive until dropped, with cached base RGBA pixels
/// and deduplicated badge/tooltip updates.
#[cfg(not(target_os = "linux"))]
pub struct TrayHandle {
    icon: TrayIcon,
    base_rgba: Vec<u8>,
    width: u32,
    height: u32,
    /// Visual badge bucket last applied to the OS tray icon (`0..=100`, where `100` = `99+`).
    last_badge: AtomicUsize,
    last_tooltip: Mutex<String>,
}

#[cfg(not(target_os = "linux"))]
impl TrayHandle {
    /// Updates the system tray tooltip (supported on Windows / macOS).
    pub fn set_tooltip(&self, tooltip: &str) {
        if let Ok(mut prev) = self.last_tooltip.lock() {
            if prev.as_str() == tooltip {
                return;
            }
            *prev = tooltip.to_string();
        }
        let _ = self.icon.set_tooltip(Some(tooltip));
    }

    /// Updates both the tray icon's unread badge and tooltip, skipping OS calls when unchanged.
    pub fn update_status(&self, unread: usize, state_note: Option<&str>) {
        let tooltip = format_tray_tooltip(unread, state_note);
        self.set_tooltip(&tooltip);

        let bucket = unread.min(100);
        let prev = self.last_badge.load(Ordering::Relaxed);
        if bucket == prev {
            return;
        }
        let rgba = render_badged_tray_rgba(&self.base_rgba, self.width, self.height, unread);
        if let Ok(next_icon) = Icon::from_rgba(rgba, self.width, self.height) {
            if self.icon.set_icon(Some(next_icon)).is_ok() {
                self.last_badge.store(bucket, Ordering::Relaxed);
            }
        }
    }
}

/// Formats the tray hover tooltip from unread count and optional connection state note.
pub fn format_tray_tooltip(unread: usize, state_note: Option<&str>) -> String {
    match (unread, state_note) {
        (1, Some(note)) => format!("Zalỏ — 1 unread message ({note})"),
        (n, Some(note)) if n > 1 => format!("Zalỏ — {n} unread messages ({note})"),
        (1, None) => "Zalỏ — 1 unread message".to_string(),
        (n, None) if n > 1 => format!("Zalỏ — {n} unread messages"),
        (0, Some(note)) => format!("Zalỏ — {note}"),
        (0, None) => "Zalỏ".to_string(),
        _ => "Zalỏ".to_string(),
    }
}

fn load_base_tray_rgba() -> Result<(Vec<u8>, u32, u32), String> {
    let img = image::load_from_memory(TRAY_ICON_PNG)
        .map_err(|e| format!("Failed to decode embedded tray icon PNG: {e}"))?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Ok((img.into_raw(), width, height))
}

/// Composites a high-contrast Material Red unread badge onto the top-right corner of the base
/// 32×32 RGBA tray icon. Returns the unmodified base pixels when `unread == 0`.
pub fn render_badged_tray_rgba(base_rgba: &[u8], width: u32, height: u32, unread: usize) -> Vec<u8> {
    let mut out = base_rgba.to_vec();
    if unread == 0 || width < 16 || height < 16 || base_rgba.len() != (width * height * 4) as usize
    {
        return out;
    }

    let label = if unread > 99 {
        "99+".to_string()
    } else {
        unread.to_string()
    };

    // Choose crisp bitmap font & pill dimensions sized for legibility on 16–32 px Windows tray slots.
    let (glyph_w, glyph_h, gap, pad_x, pad_y) = if label.len() <= 2 {
        (4usize, 6usize, 1usize, 4usize, 4usize)
    } else {
        // "99+": compact 3×5 glyphs (11 px wide) inside a 19×13 pill in top-right of 32×32 icon.
        (3usize, 5usize, 1usize, 4usize, 4usize)
    };

    let text_w = label.len() * glyph_w + label.len().saturating_sub(1) * gap;
    let badge_h = (glyph_h + pad_y * 2) as f32;
    let badge_w = ((text_w + pad_x * 2) as f32).max(badge_h); // circle for single digit, pill for 2+ chars

    // Anchor at top-right corner with 0.5 px safety inset so anti-aliased edge never clips.
    let bx1 = (width as f32) - 0.5;
    let bx0 = (bx1 - badge_w).max(0.5);
    let by0 = 0.5;
    let by1 = (by0 + badge_h).min((height as f32) - 0.5);

    let cx = (bx0 + bx1) * 0.5;
    let cy = (by0 + by1) * 0.5;
    let half_w = (bx1 - bx0) * 0.5;
    let half_h = (by1 - by0) * 0.5;
    let radius = half_h;

    // Material Red fill (#E53935) + crisp dark rim (#16161A) for contrast on both light/dark taskbars.
    let fill = [229.0f32, 57.0, 53.0];
    let border = [22.0f32, 22.0, 26.0];
    let border_w = 1.15f32;

    let min_x = (bx0 - border_w - 1.5).floor().max(0.0) as u32;
    let max_x = (bx1 + border_w + 1.5).ceil().min(width as f32) as u32;
    let min_y = (by0 - border_w - 1.5).floor().max(0.0) as u32;
    let max_y = (by1 + border_w + 1.5).ceil().min(height as f32) as u32;

    for py in min_y..max_y {
        for px in min_x..max_x {
            let x = px as f32 + 0.5 - cx;
            let y = py as f32 + 0.5 - cy;
            let dist = rounded_box_sdf(x, y, half_w, half_h, radius);

            // Outer dark outline ring then inner red fill, both anti-aliased over 1 px.
            let outer_alpha = (border_w + 0.5 - dist).clamp(0.0, 1.0);
            if outer_alpha <= 0.0 {
                continue;
            }
            let inner_alpha = (0.5 - dist).clamp(0.0, 1.0);

            let idx = ((py * width + px) * 4) as usize;
            blend_pixel(&mut out[idx..idx + 4], border, outer_alpha * 0.88);
            if inner_alpha > 0.0 {
                blend_pixel(&mut out[idx..idx + 4], fill, inner_alpha);
            }
        }
    }

    // Center crisp white bitmap digits inside the badge.
    let origin_x = (cx - (text_w as f32) * 0.5).round() as i32;
    let origin_y = (cy - (glyph_h as f32) * 0.5).round() as i32;
    for (i, ch) in label.chars().enumerate() {
        let gx = origin_x + (i * (glyph_w + gap)) as i32;
        if glyph_w == 4 {
            let rows = glyph_4x6(ch);
            for (ry, &bits) in rows.iter().enumerate() {
                for rx in 0..4 {
                    if (bits & (1 << (3 - rx))) != 0 {
                        set_white_pixel(&mut out, width, height, gx + rx, origin_y + ry as i32);
                    }
                }
            }
        } else {
            let rows = glyph_3x5(ch);
            for (ry, &bits) in rows.iter().enumerate() {
                for rx in 0..3 {
                    if (bits & (1 << (2 - rx))) != 0 {
                        set_white_pixel(&mut out, width, height, gx + rx, origin_y + ry as i32);
                    }
                }
            }
        }
    }

    out
}

/// Signed distance to an axis-aligned rounded rectangle centered at the origin.
fn rounded_box_sdf(x: f32, y: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = x.abs() - (half_w - r);
    let qy = y.abs() - (half_h - r);
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

fn blend_pixel(dst: &mut [u8], src_rgb: [f32; 3], src_a: f32) {
    let sa = src_a.clamp(0.0, 1.0);
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0001 {
        dst.copy_from_slice(&[0, 0, 0, 0]);
        return;
    }
    for c in 0..3 {
        let blended = (src_rgb[c] * sa + (dst[c] as f32) * da * (1.0 - sa)) / out_a;
        dst[c] = blended.round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn set_white_pixel(buf: &mut [u8], width: u32, height: u32, x: i32, y: i32) {
    if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
        return;
    }
    let idx = ((y as u32 * width + x as u32) * 4) as usize;
    buf[idx] = 255;
    buf[idx + 1] = 255;
    buf[idx + 2] = 255;
    buf[idx + 3] = 255;
}

/// Crisp 4×6 bitmap font for digits `0..=9` (4 bits per row, MSB = leftmost pixel).
fn glyph_4x6(ch: char) -> [u8; 6] {
    match ch {
        '0' => [0b0110, 0b1001, 0b1001, 0b1001, 0b1001, 0b0110],
        '1' => [0b0010, 0b0110, 0b0010, 0b0010, 0b0010, 0b0111],
        '2' => [0b0110, 0b1001, 0b0010, 0b0100, 0b1000, 0b1111],
        '3' => [0b1110, 0b0001, 0b0110, 0b0001, 0b0001, 0b1110],
        '4' => [0b1001, 0b1001, 0b1111, 0b0001, 0b0001, 0b0001],
        '5' => [0b1111, 0b1000, 0b1110, 0b0001, 0b0001, 0b1110],
        '6' => [0b0110, 0b1000, 0b1110, 0b1001, 0b1001, 0b0110],
        '7' => [0b1111, 0b0001, 0b0010, 0b0100, 0b0100, 0b0100],
        '8' => [0b0110, 0b1001, 0b0110, 0b1001, 0b1001, 0b0110],
        '9' => [0b0110, 0b1001, 0b0111, 0b0001, 0b0010, 0b1100],
        _ => [0; 6],
    }
}

/// Compact 3×5 bitmap font for `"99+"` (3 bits per row, MSB = leftmost pixel).
fn glyph_3x5(ch: char) -> [u8; 5] {
    match ch {
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        '+' => [0b000, 0b010, 0b111, 0b010, 0b000],
        _ => [0; 5],
    }
}

/// Initializes the native system tray icon and forwards menu/click actions into `event_tx`.
///
/// Gracefully returns `None` on headless Linux / CI environments where no display server
/// or AppIndicator runtime is available.
#[cfg(not(target_os = "linux"))]
pub fn spawn_system_tray(event_tx: broadcast::Sender<BackendEvent>) -> Option<TrayHandle> {
    let (base_rgba, width, height) = match load_base_tray_rgba() {
        Ok(v) => v,
        Err(err) => {
            tracing::warn!("{err}");
            return None;
        }
    };
    let icon = match Icon::from_rgba(base_rgba.clone(), width, height) {
        Ok(i) => i,
        Err(err) => {
            tracing::warn!("Failed to build tray icon from RGBA: {err}");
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
            // That opens the window. The menu is for the right button.
            .with_menu_on_left_click(false)
            .build()
    }));

    let tray_icon = match build_res {
        Ok(Ok(icon)) => icon,
        Ok(Err(err)) => {
            tracing::warn!("System tray unavailable: {err}");
            return None;
        }
        Err(_) => {
            tracing::warn!(
                "System tray initialization panicked (headless/no GTK loop); continuing without tray"
            );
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
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| match ev {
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
    }));

    Some(TrayHandle {
        icon: tray_icon,
        base_rgba,
        width,
        height,
        last_badge: AtomicUsize::new(0),
        last_tooltip: Mutex::new("Zalỏ".to_string()),
    })
}

#[cfg(target_os = "linux")]
pub use linux::{spawn_system_tray, TrayHandle};

#[cfg(target_os = "linux")]
mod linux {
    //! Linux tray: a `ksni` StatusNotifierItem served from a dedicated thread with its own
    //! single-threaded Tokio runtime. `TrayHandle` is a cheap `Send` channel sender, so it can
    //! be driven from any thread or async task (unlike GTK-based `tray-icon`, which needs a GTK
    //! main loop that neither the daemon nor GPUI runs on Linux). Shows natively on KDE,
    //! XFCE, Cinnamon, etc., and on GNOME with the AppIndicator extension.

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;

    use ksni::menu::{MenuItem, StandardItem};
    use ksni::TrayMethods;
    use tokio::sync::{broadcast, mpsc};

    use super::{
        format_tray_tooltip, load_base_tray_rgba, render_badged_tray_rgba, spawn_exit_watchdog,
        TrayCommand, TRAY_QUIT_DEADLINE,
    };
    use crate::backend::BackendEvent;

    enum TrayUpdate {
        Tooltip(String),
        Icon(Vec<u8>),
    }

    /// Handle keeping the StatusNotifierItem alive until dropped (dropping closes the channel,
    /// which shuts the tray service down), with deduplicated badge/tooltip updates.
    pub struct TrayHandle {
        tx: mpsc::UnboundedSender<TrayUpdate>,
        base_rgba: Vec<u8>,
        width: u32,
        height: u32,
        last_badge: AtomicUsize,
        last_tooltip: Mutex<String>,
    }

    impl TrayHandle {
        /// Updates the tray tooltip.
        pub fn set_tooltip(&self, tooltip: &str) {
            if let Ok(mut prev) = self.last_tooltip.lock() {
                if prev.as_str() == tooltip {
                    return;
                }
                *prev = tooltip.to_string();
            }
            let _ = self.tx.send(TrayUpdate::Tooltip(tooltip.to_string()));
        }

        /// Updates both the tray icon's unread badge and tooltip, skipping updates when unchanged.
        pub fn update_status(&self, unread: usize, state_note: Option<&str>) {
            let tooltip = format_tray_tooltip(unread, state_note);
            self.set_tooltip(&tooltip);

            let bucket = unread.min(100);
            if self.last_badge.swap(bucket, Ordering::Relaxed) == bucket {
                return;
            }
            let rgba = render_badged_tray_rgba(&self.base_rgba, self.width, self.height, unread);
            let _ = self.tx.send(TrayUpdate::Icon(rgba_to_argb(&rgba)));
        }
    }

    /// Converts straight RGBA8 pixels to the ARGB32 (network byte order) the SNI spec expects.
    pub(super) fn rgba_to_argb(rgba: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(rgba.len());
        for px in rgba.chunks_exact(4) {
            out.extend_from_slice(&[px[3], px[0], px[1], px[2]]);
        }
        out
    }

    struct ZaloTray {
        argb: Vec<u8>,
        width: i32,
        height: i32,
        tooltip: String,
        events: broadcast::Sender<BackendEvent>,
    }

    impl ZaloTray {
        fn send(&self, cmd: TrayCommand) {
            if cmd == TrayCommand::Quit {
                spawn_exit_watchdog(TRAY_QUIT_DEADLINE);
            }
            let _ = self.events.send(BackendEvent::TrayAction(cmd));
        }
    }

    impl ksni::Tray for ZaloTray {
        fn id(&self) -> String {
            "zalom3ui".into()
        }

        fn title(&self) -> String {
            "Zalỏ".into()
        }

        fn category(&self) -> ksni::Category {
            ksni::Category::Communications
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            vec![ksni::Icon {
                width: self.width,
                height: self.height,
                data: self.argb.clone(),
            }]
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: self.tooltip.clone(),
                ..Default::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.send(TrayCommand::ShowWindow);
        }

        fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
            tracing::warn!(
                "No system tray to show the icon in ({reason:?}). On GNOME, install/enable the \
                 AppIndicator extension (gnome-shell-extension-appindicator)"
            );
            // It may still come: at login, the panel often starts later than this.
            true
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            vec![
                StandardItem {
                    label: "Open Zalỏ".into(),
                    activate: Box::new(|t: &mut Self| t.send(TrayCommand::ShowWindow)),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Pause / Resume".into(),
                    activate: Box::new(|t: &mut Self| t.send(TrayCommand::TogglePause)),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Quit".into(),
                    icon_name: "application-exit".into(),
                    activate: Box::new(|t: &mut Self| t.send(TrayCommand::Quit)),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    /// Registers the StatusNotifierItem and forwards menu/click actions into `event_tx`.
    ///
    /// Returns `None` on headless sessions or without a D-Bus session bus. The icon appears as soon
    /// as a StatusNotifierWatcher (tray host) is running.
    pub fn spawn_system_tray(event_tx: broadcast::Sender<BackendEvent>) -> Option<TrayHandle> {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            tracing::info!("Headless Linux detected; skipping system tray initialization");
            return None;
        }
        let (base_rgba, width, height) = match load_base_tray_rgba() {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!("{err}");
                return None;
            }
        };
        let tray = ZaloTray {
            argb: rgba_to_argb(&base_rgba),
            width: width as i32,
            height: height as i32,
            tooltip: "Zalỏ".into(),
            events: event_tx,
        };

        let (tx, mut rx) = mpsc::unbounded_channel::<TrayUpdate>();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        let spawned = std::thread::Builder::new()
            .name("zalo-tray".to_string())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("tray runtime: {e}")));
                        return;
                    }
                };
                rt.block_on(async move {
                    let tray = tray.assume_sni_available(true).spawn();
                    let handle = match tokio::time::timeout(Duration::from_secs(4), tray).await {
                        Ok(Ok(h)) => h,
                        Ok(Err(e)) => {
                            let _ = ready_tx.send(Err(e.to_string()));
                            return;
                        }
                        Err(_) => {
                            let _ = ready_tx.send(Err("D-Bus tray registration timed out".into()));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(()));
                    while let Some(update) = rx.recv().await {
                        let applied = handle
                            .update(|t| match update {
                                TrayUpdate::Tooltip(tip) => t.tooltip = tip,
                                TrayUpdate::Icon(argb) => t.argb = argb,
                            })
                            .await;
                        if applied.is_none() {
                            break;
                        }
                    }
                    handle.shutdown().await;
                });
            });
        if let Err(e) = spawned {
            tracing::warn!("Failed to start tray thread: {e}");
            return None;
        }
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Some(TrayHandle {
                tx,
                base_rgba,
                width,
                height,
                last_badge: AtomicUsize::new(0),
                last_tooltip: Mutex::new("Zalỏ".to_string()),
            }),
            Ok(Err(err)) => {
                tracing::warn!("System tray unavailable ({err}); continuing without tray");
                None
            }
            Err(_) => {
                tracing::warn!("System tray registration timed out; continuing without tray");
                None
            }
        }
    }
}

#[repr(C)]
#[allow(dead_code)]
struct FlashWInfo {
    cb_size: u32,
    hwnd: isize,
    dw_flags: u32,
    u_count: u32,
    dw_timeout: u32,
}

#[allow(dead_code)]
const FLASHW_TRAY: u32 = 0x0000_0002;
#[allow(dead_code)]
const FLASHW_TIMERNOFG: u32 = 0x0000_000C;

/// Flashes the application's Windows taskbar button when an unfocused window needs attention.
/// Safe no-op when `hwnd == 0` or on non-Windows platforms.
pub fn flash_window_taskbar(hwnd: isize) {
    #[cfg(windows)]
    {
        if hwnd == 0 {
            return;
        }
        #[link(name = "user32")]
        extern "system" {
            fn FlashWindowEx(pfwi: *const FlashWInfo) -> i32;
        }
        let info = FlashWInfo {
            cb_size: std::mem::size_of::<FlashWInfo>() as u32,
            hwnd,
            dw_flags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            u_count: 3,
            dw_timeout: 0,
        };
        unsafe {
            FlashWindowEx(&info as *const FlashWInfo);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_tray_icon_decodes_cleanly() {
        let (rgba, w, h) = load_base_tray_rgba().expect("embedded icon decodes");
        assert_eq!((w, h), (32, 32));
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        #[cfg(not(target_os = "linux"))]
        assert!(Icon::from_rgba(rgba, w, h).is_ok());
    }

    #[test]
    fn badged_tray_icon_renders_valid_rgba_for_zero_single_double_and_overflow() {
        let (base, w, h) = load_base_tray_rgba().unwrap();

        // Zero unread returns unmodified base pixels.
        let zero = render_badged_tray_rgba(&base, w, h, 0);
        assert_eq!(zero, base);

        // Single digit, double digit, and 99+ all produce valid Icons with red badge & white text.
        for count in [1usize, 9, 42, 150] {
            let badged = render_badged_tray_rgba(&base, w, h, count);
            assert_eq!(badged.len(), base.len());
            assert_ne!(badged, base, "unread={count} must draw badge pixels");
            let has_red = badged
                .chunks_exact(4)
                .any(|px| px[0] >= 210 && px[1] <= 80 && px[2] <= 80 && px[3] == 255);
            let has_white_glyph = badged
                .chunks_exact(4)
                .enumerate()
                .any(|(i, px)| {
                    let x = (i as u32) % w;
                    let y = (i as u32) / w;
                    x >= 14 && y < 14 && px == [255, 255, 255, 255]
                });
            assert!(has_red, "unread={count} missing red badge");
            assert!(has_white_glyph, "unread={count} missing white digit pixels");
            assert_eq!(badged.len(), (w * h * 4) as usize);
            #[cfg(not(target_os = "linux"))]
            assert!(Icon::from_rgba(badged, w, h).is_ok());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rgba_is_converted_to_sni_argb() {
        let argb = super::linux::rgba_to_argb(&[0x11, 0x22, 0x33, 0x44, 0xAA, 0xBB, 0xCC, 0xDD]);
        assert_eq!(argb, vec![0x44, 0x11, 0x22, 0x33, 0xDD, 0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn format_tray_tooltip_covers_unread_and_status_notes() {
        assert_eq!(format_tray_tooltip(0, None), "Zalỏ");
        assert_eq!(format_tray_tooltip(0, Some("Paused")), "Zalỏ — Paused");
        assert_eq!(format_tray_tooltip(1, None), "Zalỏ — 1 unread message");
        assert_eq!(format_tray_tooltip(5, None), "Zalỏ — 5 unread messages");
        assert_eq!(
            format_tray_tooltip(3, Some("Reconnecting…")),
            "Zalỏ — 3 unread messages (Reconnecting…)"
        );
    }

    #[test]
    fn flash_window_info_matches_win32_abi_and_zero_hwnd_is_safe() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<FlashWInfo>(), 32);
        #[cfg(target_pointer_width = "32")]
        assert_eq!(std::mem::size_of::<FlashWInfo>(), 20);
        flash_window_taskbar(0);
    }
}
