//! Zalỏ for Windows — Zero-WebView2 Native Rust (GPUI) Material 3 Expressive Desktop Entrypoint.
//!
//! Runs as a single multi-mode binary:
//! - `--daemon`: headless resident tray daemon (`EmbeddedCore`, notifications, tray icon, relay,
//!   scheduler, local loopback IPC) — never initializes GPUI, Direct3D 11, or DirectWrite.
//! - `--minimized` / `-m` / `--tray`: ensures `--daemon` is running and exits immediately.
//! - `--ui [--wake-call=<id>]`: opens the GPUI window attached to the running daemon.
//! - `--quit-daemon`: cleanly shuts down any running daemon for this data directory (NSIS / updater).
//! - `--single-process`: legacy single-process escape hatch.
//! - *(default)*: ensures `--daemon` is running; focuses an existing GUI window or opens GPUI.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::Duration;

use single_instance::SingleInstance;
use zalom3ui_windows_lib::backend::daemon::{
    ensure_daemon_running, parse_cli_mode, request_open_window_on_daemon, run_daemon_main,
    scoped_instance_name, send_quit_to_running_daemon, wait_for_instances_to_exit, CliMode,
};
use zalom3ui_windows_lib::backend::daemon_ipc::DaemonLock;
use zalom3ui_windows_lib::backend::settings_store::resolve_app_root_dir;
use zalom3ui_windows_lib::ui;

const DAEMON_BOOT_TIMEOUT: Duration = Duration::from_secs(5);

fn main() {
    // Initialize structured tracing logs.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    // Demo mode (`ZALO_DEMO=1`) runs standalone with sample data and its own temp folder.
    let demo = std::env::var_os("ZALO_DEMO").is_some_and(|v| !v.is_empty() && v != "0");
    if demo {
        run_gpui_single_process(false);
        return;
    }

    let root_dir = resolve_app_root_dir();
    let mode = parse_cli_mode(std::env::args().skip(1));
    zalom3ui_windows_lib::backend::updater::cleanup_replaced_executable();

    match mode {
        CliMode::QuitDaemon => {
            match send_quit_to_running_daemon(&root_dir) {
                Ok(true) => tracing::info!("Stopped running Zalỏ background daemon."),
                Ok(false) => tracing::info!("No running Zalỏ background daemon found."),
                Err(err) => tracing::warn!("--quit-daemon error: {err}"),
            }
        }
        CliMode::Daemon => {
            let lock_name = scoped_instance_name("daemon", &root_dir);
            let _daemon_instance = match SingleInstance::new(&lock_name) {
                Ok(inst) => {
                    if !inst.is_single() {
                        tracing::info!("Zalỏ background daemon is already running; exiting.");
                        return;
                    }
                    Some(inst)
                }
                Err(err) => {
                    tracing::warn!("Daemon SingleInstance check failed ({err}); continuing.");
                    None
                }
            };
            if let Err(err) = run_daemon_main(Some(root_dir)) {
                tracing::error!("Zalỏ background daemon exited with error: {err}");
            }
        }
        CliMode::Minimized => {
            tracing::info!("Starting Zalỏ minimized in headless Eco Tray daemon (--minimized).");
            if let Err(err) = ensure_daemon_running(&root_dir, DAEMON_BOOT_TIMEOUT) {
                tracing::warn!(
                    "Headless daemon boot failed ({err}); falling back to single-process Eco Tray."
                );
                run_gpui_single_process_locked(&root_dir, true);
            }
        }
        CliMode::SingleProcess { start_minimized } => {
            tracing::info!("Starting Zalỏ in legacy single-process mode (--single-process).");
            run_gpui_single_process_locked(&root_dir, start_minimized);
        }
        CliMode::Ui { wake_call_id } => {
            launch_daemon_backed_gui(root_dir, wake_call_id);
        }
        CliMode::Default => {
            launch_daemon_backed_gui(root_dir, None);
        }
        CliMode::RelaunchAfterUpdate => {
            // The previous version is still closing its window and daemon.
            if !wait_for_instances_to_exit(&root_dir, Duration::from_secs(20)) {
                tracing::warn!("Previous Zalỏ instance is still running; launching anyway.");
            }
            // The old Windows executable is unlocked now that it has exited.
            zalom3ui_windows_lib::backend::updater::cleanup_replaced_executable();
            launch_daemon_backed_gui(root_dir, None);
        }
    }
}

fn launch_daemon_backed_gui(root_dir: PathBuf, wake_call_id: Option<String>) {
    let lock = match ensure_daemon_running(&root_dir, DAEMON_BOOT_TIMEOUT) {
        Ok(lock) => lock,
        Err(err) => {
            tracing::warn!(
                "Could not start background daemon ({err}); falling back to single-process mode."
            );
            run_gpui_single_process_locked(&root_dir, false);
            return;
        }
    };

    let gui_lock_name = scoped_instance_name("gui", &root_dir);
    let _gui_instance = match SingleInstance::new(&gui_lock_name) {
        Ok(inst) => {
            if !inst.is_single() {
                tracing::info!("Zalỏ GUI window is already open; activating existing window.");
                let _ = request_open_window_on_daemon(&lock, wake_call_id);
                return;
            }
            Some(inst)
        }
        Err(err) => {
            tracing::warn!("GUI SingleInstance check failed ({err}); continuing.");
            None
        }
    };

    run_gpui_with_daemon(root_dir, lock);
}

fn run_gpui_with_daemon(root_dir: PathBuf, lock: DaemonLock) {
    ui::typography::prepare_linux_emoji_fontconfig(&root_dir);
    let _tokio = ui::runtime::tokio_runtime().enter();

    gpui_kit::platform::application()
        .with_assets(ui::icons::AppAssets)
        .with_quit_mode(gpui_kit::QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui::launch_with_daemon(cx, root_dir, lock);
        });
}

fn run_gpui_single_process_locked(root_dir: &std::path::Path, start_minimized: bool) {
    let lock_name = scoped_instance_name("single", root_dir);
    let _instance = match SingleInstance::new(&lock_name) {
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
    };
    run_gpui_single_process(start_minimized);
}

fn run_gpui_single_process(start_minimized: bool) {
    let root_dir = resolve_app_root_dir();
    ui::typography::prepare_linux_emoji_fontconfig(&root_dir);
    let _tokio = ui::runtime::tokio_runtime().enter();

    gpui_kit::platform::application()
        .with_assets(ui::icons::AppAssets)
        .with_quit_mode(gpui_kit::QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui::launch_with_options(cx, start_minimized);
        });
}
