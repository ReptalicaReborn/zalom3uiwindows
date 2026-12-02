//! Zalỏ for Windows — Tauri v2 + in-process `zalo-server::EmbeddedCore` backend.

pub mod backup;
pub mod calls_bridge;
pub mod core_manager;
pub mod events;
pub mod export;
pub mod relay;
pub mod scheduler;
pub mod settings_store;
pub mod tray;

use std::path::PathBuf;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde_json::Value;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{Manager, RunEvent, State, WindowEvent};
use zalo_server::embedded::Body;

use crate::calls_bridge::{CallAudioBridge, CallRecorder};
use crate::core_manager::{CoreManager, CoreResponseDto};
use crate::events::PresenceState;
use crate::relay::{RelayManager, RelayQrDto, RelayStatusDto};
use crate::scheduler::SchedulerStore;
use crate::settings_store::{resolve_app_root_dir, SettingsStore};
use crate::tray::TrayState;

// ---- Core Lifecycle & API IPC Commands ----

#[tauri::command]
async fn core_start(core_mgr: State<'_, Arc<CoreManager>>) -> Result<bool, String> {
    core_mgr.start()
}

#[tauri::command]
async fn core_stop(
    core_mgr: State<'_, Arc<CoreManager>>,
    call_audio: State<'_, Arc<CallAudioBridge>>,
) -> Result<(), String> {
    let _ = call_audio.close();
    core_mgr.stop()
}

#[tauri::command]
async fn core_restart(
    core_mgr: State<'_, Arc<CoreManager>>,
    call_audio: State<'_, Arc<CallAudioBridge>>,
) -> Result<bool, String> {
    let _ = call_audio.close();
    core_mgr.restart()
}

#[tauri::command]
async fn core_request(
    core_mgr: State<'_, Arc<CoreManager>>,
    method: String,
    path_and_query: String,
    content_type: Option<String>,
    body_base64: Option<String>,
) -> Result<CoreResponseDto, String> {
    let body_bytes = match body_base64 {
        Some(ref b64) if !b64.is_empty() => BASE64
            .decode(b64)
            .map_err(|e| format!("Invalid base64 request body: {e}"))?,
        _ => Vec::new(),
    };
    let res = core_mgr
        .request(
            &method,
            &path_and_query,
            content_type.as_deref(),
            Body::from(body_bytes),
        )
        .await?;
    Ok(CoreResponseDto::from(res))
}

#[tauri::command]
async fn core_request_file(
    core_mgr: State<'_, Arc<CoreManager>>,
    method: String,
    path_and_query: String,
    content_type: Option<String>,
    file_path: String,
) -> Result<CoreResponseDto, String> {
    let res = core_mgr
        .request_file(
            &method,
            &path_and_query,
            content_type.as_deref(),
            &PathBuf::from(file_path),
        )
        .await?;
    Ok(CoreResponseDto::from(res))
}

#[tauri::command]
async fn core_save_temp_bytes(
    core_mgr: State<'_, Arc<CoreManager>>,
    filename: String,
    bytes_base64: String,
) -> Result<String, String> {
    let bytes = BASE64
        .decode(&bytes_base64)
        .map_err(|e| format!("Invalid base64 temp file payload: {e}"))?;
    let path = core_mgr.save_temp_bytes(&filename, &bytes)?;
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
async fn core_get_startup_log(core_mgr: State<'_, Arc<CoreManager>>) -> Result<String, String> {
    Ok(core_mgr.get_startup_log())
}

#[tauri::command]
async fn core_get_system_accent() -> Result<Option<String>, String> {
    Ok(CoreManager::get_system_accent())
}

// ---- Settings & Presence IPC Commands ----

#[tauri::command]
async fn settings_load(settings: State<'_, Arc<SettingsStore>>) -> Result<Value, String> {
    Ok(settings.load())
}

#[tauri::command]
async fn settings_save(
    store: State<'_, Arc<SettingsStore>>,
    settings: Value,
) -> Result<(), String> {
    store.save(settings)
}

#[tauri::command]
async fn app_set_presence(
    presence: State<'_, Arc<PresenceState>>,
    core_mgr: State<'_, Arc<CoreManager>>,
    kind: Option<String>,
    id: Option<String>,
) -> Result<(), String> {
    presence.set_active(kind.clone(), id.clone());
    // Forward active chat presence to the embedded core when running so server-side notify matches.
    if core_mgr.current().is_some() {
        let body = serde_json::json!({
            "kind": kind,
            "id": id,
        })
        .to_string();
        let _ = core_mgr
            .request(
                "PUT",
                "/api/presence",
                Some("application/json"),
                Body::from(body.into_bytes()),
            )
            .await;
    }
    Ok(())
}

// ---- Android Relay Server IPC Commands ----

#[tauri::command]
async fn relay_get_status(
    relay_mgr: State<'_, Arc<RelayManager>>,
) -> Result<RelayStatusDto, String> {
    relay_mgr.get_status()
}

#[tauri::command]
async fn relay_configure(
    app: tauri::AppHandle,
    relay_mgr: State<'_, Arc<RelayManager>>,
    enabled: bool,
    host: Option<String>,
    port: Option<u16>,
    custom_url: Option<String>,
    regenerate_token: Option<bool>,
) -> Result<RelayStatusDto, String> {
    let status = relay_mgr
        .configure(enabled, host, port, custom_url, regenerate_token)
        .await?;
    let _ = tauri::Emitter::emit(&app, "relay-status", &status);
    Ok(status)
}

#[tauri::command]
async fn relay_get_qr(
    relay_mgr: State<'_, Arc<RelayManager>>,
    url: String,
) -> Result<RelayQrDto, String> {
    relay_mgr.get_qr(&url)
}

// ---- Call Audio Bridge & Recording IPC Commands ----

#[tauri::command]
async fn call_audio_open(
    core_mgr: State<'_, Arc<CoreManager>>,
    call_audio: State<'_, Arc<CallAudioBridge>>,
    on_frame: Channel<InvokeResponseBody>,
) -> Result<(), String> {
    let core = core_mgr
        .current()
        .ok_or_else(|| "EmbeddedCore is not running".to_string())?;
    call_audio.inner().open(&core, on_frame)
}

#[tauri::command]
async fn call_audio_send(
    call_audio: State<'_, Arc<CallAudioBridge>>,
    frame: Vec<u8>,
) -> Result<(), String> {
    call_audio.send(frame)
}

#[tauri::command]
async fn call_audio_close(call_audio: State<'_, Arc<CallAudioBridge>>) -> Result<(), String> {
    call_audio.close()
}

#[tauri::command]
async fn call_recording_start(
    recorder: State<'_, Arc<CallRecorder>>,
    call_id: String,
    peer_name: String,
) -> Result<String, String> {
    recorder.start(&call_id, &peer_name)
}

#[tauri::command]
async fn call_recording_stop(
    recorder: State<'_, Arc<CallRecorder>>,
) -> Result<Option<String>, String> {
    recorder.stop()
}

// ---- Scheduled Messages & Reminders IPC Commands ----

#[tauri::command]
async fn scheduled_list(scheduler: State<'_, Arc<SchedulerStore>>) -> Result<Value, String> {
    Ok(scheduler.scheduled_list())
}

#[tauri::command]
async fn scheduled_add(
    scheduler: State<'_, Arc<SchedulerStore>>,
    item: Value,
) -> Result<Value, String> {
    scheduler.scheduled_add(item)
}

#[tauri::command]
async fn scheduled_remove(
    scheduler: State<'_, Arc<SchedulerStore>>,
    id: String,
) -> Result<(), String> {
    scheduler.scheduled_remove(&id)
}

#[tauri::command]
async fn reminders_list(scheduler: State<'_, Arc<SchedulerStore>>) -> Result<Value, String> {
    Ok(scheduler.reminders_list())
}

#[tauri::command]
async fn reminders_add(
    scheduler: State<'_, Arc<SchedulerStore>>,
    item: Value,
) -> Result<Value, String> {
    scheduler.reminders_add(item)
}

#[tauri::command]
async fn reminders_remove(
    scheduler: State<'_, Arc<SchedulerStore>>,
    id: String,
) -> Result<(), String> {
    scheduler.reminders_remove(&id)
}

// ---- Encrypted Backup & Chat Export IPC Commands ----

#[tauri::command]
async fn backup_export(
    core_mgr: State<'_, Arc<CoreManager>>,
    password: String,
    dest_path: String,
) -> Result<String, String> {
    let core = Arc::clone(core_mgr.inner());
    let dest = PathBuf::from(dest_path);
    tokio::task::spawn_blocking(move || backup::export_backup(&core, &password, &dest))
        .await
        .map_err(|e| format!("Backup export task failed: {e}"))?
}

#[tauri::command]
async fn backup_restore(
    core_mgr: State<'_, Arc<CoreManager>>,
    scheduler: State<'_, Arc<SchedulerStore>>,
    password: String,
    src_path: String,
) -> Result<(), String> {
    let core = Arc::clone(core_mgr.inner());
    let sched = Arc::clone(scheduler.inner());
    let src = PathBuf::from(src_path);
    // Run decrypt + atomic swap on blocking thread, then restart core on Tokio runtime if needed.
    backup::restore_backup(&core, Some(&sched), &password, &src)
}

#[tauri::command]
async fn chat_export(
    core_mgr: State<'_, Arc<CoreManager>>,
    kind: String,
    id: String,
    thread_name: String,
    format: String,
    dest_path: String,
) -> Result<String, String> {
    export::export_chat(
        core_mgr.inner(),
        &kind,
        &id,
        &thread_name,
        &format,
        &PathBuf::from(dest_path),
    )
    .await
}

/// Entrypoint launching the Tauri v2 desktop application.
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    let root_dir = resolve_app_root_dir();
    let settings_store = Arc::new(SettingsStore::open(&root_dir));
    let core_mgr = Arc::new(CoreManager::new(root_dir.clone(), Arc::clone(&settings_store)));
    let presence = Arc::new(PresenceState::new());
    let relay_mgr = Arc::new(RelayManager::new(
        Arc::clone(&core_mgr),
        Arc::clone(&settings_store),
    ));
    let call_audio = Arc::new(CallAudioBridge::new());
    let call_recorder = Arc::new(CallRecorder::new(root_dir.clone()));
    let scheduler_store = Arc::new(SchedulerStore::open(&root_dir));
    let tray_state = Arc::new(TrayState::new());

    let core_for_setup = Arc::clone(&core_mgr);
    let presence_for_setup = Arc::clone(&presence);
    let relay_for_setup = Arc::clone(&relay_mgr);
    let scheduler_for_setup = Arc::clone(&scheduler_store);

    let settings_for_window = Arc::clone(&settings_store);
    let tray_for_window = Arc::clone(&tray_state);

    let tray_for_exit = Arc::clone(&tray_state);
    let core_for_exit = Arc::clone(&core_mgr);
    let relay_for_exit = Arc::clone(&relay_mgr);
    let call_audio_for_exit = Arc::clone(&call_audio);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::open_or_recreate_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(settings_store)
        .manage(core_mgr)
        .manage(presence)
        .manage(relay_mgr)
        .manage(call_audio)
        .manage(call_recorder)
        .manage(scheduler_store)
        .manage(tray_state)
        .invoke_handler(tauri::generate_handler![
            core_start,
            core_stop,
            core_restart,
            core_request,
            core_request_file,
            core_save_temp_bytes,
            core_get_startup_log,
            core_get_system_accent,
            settings_load,
            settings_save,
            app_set_presence,
            relay_get_status,
            relay_configure,
            relay_get_qr,
            call_audio_open,
            call_audio_send,
            call_audio_close,
            call_recording_start,
            call_recording_stop,
            scheduled_list,
            scheduled_add,
            scheduled_remove,
            reminders_list,
            reminders_add,
            reminders_remove,
            backup_export,
            backup_restore,
            chat_export,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            if let Err(e) = tray::setup_tray(&handle, Arc::clone(&core_for_setup)) {
                tracing::warn!("System tray unavailable: {e}");
            }

            // Start the in-process EmbeddedCore inside Tauri's Tokio runtime.
            let core_start_ref = Arc::clone(&core_for_setup);
            let relay_start_ref = Arc::clone(&relay_for_setup);
            tauri::async_runtime::spawn(async move {
                if let Err(e) = core_start_ref.start() {
                    tracing::error!("Failed to auto-start EmbeddedCore: {e}");
                }
                relay_start_ref.maybe_autostart().await;
            });

            // Launch resident event loop and 5s scheduler loop.
            events::spawn_event_loop(handle.clone(), core_for_setup, presence_for_setup);
            scheduler::spawn_scheduler_loop(handle, core_mgr_clone_from_app(app), scheduler_for_setup);

            Ok(())
        })
        .on_window_event(move |window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    if tray_for_window.is_quit_requested() {
                        return;
                    }
                    if settings_for_window.eco_tray_mode() {
                        // Eco Tray Mode: allow window destruction so WebView2 unloads completely!
                        // `RunEvent::ExitRequested` keeps the Rust backend resident in the tray.
                        tracing::info!("Eco Tray Mode: destroying main WebView window to minimize RAM");
                    } else {
                        // Standard Tray Mode: hide window without destroying WebView2.
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Zalỏ Tauri application");

    app.run(move |_app_handle, event| match event {
        RunEvent::ExitRequested { api, .. } => {
            if !tray_for_exit.is_quit_requested() {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => {
            let _ = call_audio_for_exit.close();
            let _ = core_for_exit.stop();
            let relay = Arc::clone(&relay_for_exit);
            tauri::async_runtime::block_on(async move {
                let _ = relay.stop_server().await;
            });
        }
        _ => {}
    });
}

fn core_mgr_clone_from_app(app: &tauri::App) -> Arc<CoreManager> {
    Arc::clone(app.state::<Arc<CoreManager>>().inner())
}
