//! Headless background tray daemon (`--daemon`) for the 2-process Windows Eco Tray architecture.
//!
//! Owns `EmbeddedCore`, the Zalo event/notification loop, system tray icon (with live unread
//! badge), Android Relay server, scheduler, settings store, and local loopback IPC server
//! (`daemon_ipc.rs`) — while **never** initializing GPUI, Direct3D 11, DirectWrite, or WASAPI.
//!
//! When the user clicks the tray icon or an incoming call arrives, the daemon activates an
//! already-running GUI window (via `AllowSetForegroundWindow` + `/daemon/ws`) or spawns a fresh
//! `zalom3ui-windows.exe --ui` process.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, mpsc};

use crate::backend::core_manager::CoreManager;
use crate::backend::daemon_ipc::{
    read_daemon_lock, start_daemon_ipc, DaemonCommand, DaemonHealthDto, DaemonIpcState, DaemonLock,
    DaemonPush, DAEMON_PROTOCOL_VERSION,
};
use crate::backend::events::{spawn_event_loop, PresenceState};
use crate::backend::media_cache::MediaCache;
use crate::backend::relay::RelayManager;
use crate::backend::scheduler::{spawn_scheduler_loop, SchedulerStore};
use crate::backend::settings_store::{resolve_app_root_dir, SettingsStore};
use crate::backend::tray::{spawn_exit_watchdog, spawn_system_tray, TrayCommand, TrayHandle};
use crate::backend::BackendEvent;
use crate::models::ThreadRef;

/// Timeout used when probing an existing daemon over `127.0.0.1`.
const DAEMON_PROBE_TIMEOUT: Duration = Duration::from_millis(350);
/// How long a daemon that is running but doesn't answer yet may take to get ready: it reads all
/// chats from disk first.
const DAEMON_LOAD_TIMEOUT: Duration = Duration::from_secs(45);
/// How long to wait for a daemon that was just started before starting another.
const DAEMON_RESPAWN_AFTER: Duration = Duration::from_secs(1);
/// How long another window may take to open or to close.
const WINDOW_HANDOVER_TIMEOUT: Duration = Duration::from_secs(8);

/// Operating mode selected by CLI flags on `zalom3ui-windows.exe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliMode {
    /// Default desktop launch (ensures daemon is running, focuses existing GUI or opens GUI).
    Default,
    /// Headless resident background tray daemon (`--daemon`); never initializes GPUI/D3D11.
    Daemon,
    /// Boot straight into headless tray daemon and exit launcher (`--minimized` / `-m` / `--tray`).
    Minimized,
    /// Spawned by the daemon to open the GPUI window (`--ui [--wake-call=<id>]`).
    Ui { wake_call_id: Option<String> },
    /// Ask any running daemon for this data directory to shut down cleanly (`--quit-daemon`).
    QuitDaemon,
    /// Legacy single-process mode escape hatch (`--single-process [--minimized]`).
    SingleProcess { start_minimized: bool },
    /// Started by the in-app updater (`--relaunch-after-update`): waits for the previous version's
    /// window and daemon to exit, then launches normally.
    RelaunchAfterUpdate,
}

/// Parses CLI arguments (excluding argv[0]) into a [`CliMode`].
pub fn parse_cli_mode<I, S>(args: I) -> CliMode
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let list: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    if list.iter().any(|a| a == "--quit-daemon") {
        return CliMode::QuitDaemon;
    }
    if list.iter().any(|a| a == "--daemon") {
        return CliMode::Daemon;
    }
    if list.iter().any(|a| a == crate::backend::updater::RELAUNCH_FLAG) {
        return CliMode::RelaunchAfterUpdate;
    }
    let start_minimized = list
        .iter()
        .any(|a| matches!(a.as_str(), "--minimized" | "-m" | "--tray"));
    if list.iter().any(|a| a == "--single-process") {
        return CliMode::SingleProcess { start_minimized };
    }
    if list.iter().any(|a| a == "--ui") {
        let wake_call_id = list
            .iter()
            .find_map(|a| a.strip_prefix("--wake-call="))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return CliMode::Ui { wake_call_id };
    }
    if start_minimized {
        return CliMode::Minimized;
    }
    CliMode::Default
}

/// Builds a deterministic single-instance lock name scoped to `(role, root_dir)` so installed
/// and portable copies never collide on OS mutexes.
pub fn scoped_instance_name(role: &str, root_dir: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(root_dir.to_string_lossy().as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("com.zalom3ui.windows.{role}.{}", &digest[..16])
}

#[cfg(target_os = "linux")]
type LockHandle = std::os::unix::net::UnixListener;
#[cfg(not(target_os = "linux"))]
type LockHandle = single_instance::SingleInstance;

/// Takes the lock `name` until the handle is dropped. `None`: another process has it.
#[cfg(target_os = "linux")]
fn take_lock(name: &str) -> Result<Option<LockHandle>, String> {
    use std::os::linux::net::SocketAddrExt;
    // Not `single_instance`: processes started from this one would inherit its socket, and the
    // daemon a window starts would keep every other window from opening.
    let address = std::os::unix::net::SocketAddr::from_abstract_name(name).map_err(|e| e.to_string())?;
    match LockHandle::bind_addr(&address) {
        Ok(socket) => Ok(Some(socket)),
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

#[cfg(not(target_os = "linux"))]
fn take_lock(name: &str) -> Result<Option<LockHandle>, String> {
    let lock = LockHandle::new(name).map_err(|e| e.to_string())?;
    Ok(lock.is_single().then_some(lock))
}

/// Held by the one process that has a data folder's window (`"gui"`), its core (`"daemon"`) or
/// both (`"single"` and `"daemon"`).
pub struct InstanceLock {
    /// None where the system can't say whether another process has it.
    _handle: Option<LockHandle>,
}

impl InstanceLock {
    /// Takes the lock for `role`, unless another process has it.
    pub fn claim(role: &str, root_dir: &Path) -> Option<Self> {
        match take_lock(&scoped_instance_name(role, root_dir)) {
            Ok(None) => None,
            Ok(handle) => Some(Self { _handle: handle }),
            Err(err) => {
                tracing::warn!("Can't tell whether another Zalỏ is running ({err}); continuing.");
                Some(Self { _handle: None })
            }
        }
    }
}

/// Probes `<root_dir>/daemon.lock` and verifies that the daemon is alive and speaks the
/// matching protocol version. Returns `None` if no healthy daemon is listening.
pub async fn probe_running_daemon(root_dir: &Path) -> Option<DaemonLock> {
    let lock = read_daemon_lock(root_dir)?;
    if lock.protocol_version != DAEMON_PROTOCOL_VERSION {
        return None;
    }
    let client = reqwest::Client::builder()
        .timeout(DAEMON_PROBE_TIMEOUT)
        .no_proxy()
        .build()
        .ok()?;
    let resp = client
        .get(format!("{}/daemon/health", lock.http_base_url()))
        .bearer_auth(&lock.token)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let health: DaemonHealthDto = resp.json().await.ok()?;
    if health.protocol_version == DAEMON_PROTOCOL_VERSION {
        Some(lock)
    } else {
        None
    }
}

/// Sends `POST /daemon/quit` to a running daemon (used by `--quit-daemon`, NSIS installer, and
/// auto-updater) and waits briefly for it to release `daemon.lock`.
/// Returns `Ok(true)` if a running daemon was asked to quit, or `Ok(false)` if none was running.
pub fn send_quit_to_running_daemon(root_dir: &Path) -> Result<bool, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("Failed to create Tokio runtime for --quit-daemon: {e}"))?;

    rt.block_on(async {
        let Some(lock) = probe_running_daemon(root_dir).await else {
            return Ok(false);
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .no_proxy()
            .build()
            .map_err(|e| format!("Failed to build HTTP client: {e}"))?;
        let _ = client
            .post(format!("{}/daemon/quit", lock.http_base_url()))
            .bearer_auth(&lock.token)
            .send()
            .await;

        // Wait up to 5s for the daemon to exit and clean up daemon.lock.
        for _ in 0..50 {
            if read_daemon_lock(root_dir).is_none() || probe_running_daemon(root_dir).await.is_none()
            {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(true)
    })
}

/// Grants foreground activation permission to `pid` on Windows so an already-open GUI window
/// can raise itself cleanly when activated from the tray or a second launcher invocation.
pub fn allow_set_foreground_window(pid: u32) {
    #[cfg(windows)]
    {
        if pid == 0 {
            return;
        }
        #[link(name = "user32")]
        extern "system" {
            fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
        }
        // SAFETY: Standard Win32 user32 call with a valid process ID.
        unsafe {
            let _ = AllowSetForegroundWindow(pid);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

/// Spawns the detached headless background daemon (`current_exe() --daemon`).
pub fn spawn_daemon_process() -> Result<(), String> {
    let exe = crate::backend::updater::installed_exe_path()?;
    spawn_detached(&exe, &["--daemon"])
        .map_err(|e| format!("Failed to spawn background daemon process: {e}"))
}

/// Spawns `exe args…` fully detached (no console window, own session on Linux) so it outlives
/// the calling process.
pub fn spawn_detached(exe: &Path, args: &[&str]) -> Result<(), String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    #[cfg(target_os = "linux")]
    {
        // New session: the daemon outlives the launching terminal / GUI (no SIGHUP, no
        // shared process group for Ctrl+C).
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid() is async-signal-safe and only touches the child process.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    reap_child_in_background(child);
    Ok(())
}

/// Waits until no Zalỏ window, daemon or single-process instance holds its lock for `root_dir`
/// (the previous version during an update restart). Returns `false` on timeout.
pub fn wait_for_instances_to_exit(root_dir: &Path, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        // Each probe lock is dropped right away, releasing it for the real launch.
        let all_free = ["gui", "daemon", "single"]
            .iter()
            .all(|role| InstanceLock::claim(role, root_dir).is_some());
        if all_free {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Reaps a detached child process on Unix so exited `--ui` / `--daemon` children never linger
/// as `<defunct>` zombies (without using `SIGCHLD = SIG_IGN`, which would break `Command::output`).
fn reap_child_in_background(child: std::process::Child) {
    #[cfg(unix)]
    {
        let mut child = child;
        let _ = std::thread::Builder::new()
            .name("zalo-child-reaper".to_string())
            .spawn(move || {
                let _ = child.wait();
            });
    }
    #[cfg(not(unix))]
    {
        let _ = child;
    }
}

/// Ensures the headless daemon is running for `root_dir`, spawning `--daemon` if needed and
/// polling until `/daemon/health` responds or `wait_timeout` elapses.
pub fn ensure_daemon_running(root_dir: &Path, wait_timeout: Duration) -> Result<DaemonLock, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("Failed to build Tokio runtime for daemon bootstrap: {e}"))?;
    rt.block_on(find_or_start_daemon(root_dir, wait_timeout, spawn_daemon_process))
}

/// The daemon of `root_dir`, once it answers. `spawn` starts one where there is none.
///
/// One that is running gets longer than `wait_timeout`. The caller would run a core of its own
/// after an error, and two at a time get in each other's way: both write the same files, and Zalo
/// signs one of them out.
pub async fn find_or_start_daemon(
    root_dir: &Path,
    wait_timeout: Duration,
    spawn: impl Fn() -> Result<(), String>,
) -> Result<DaemonLock, String> {
    let started = tokio::time::Instant::now();
    let mut spawned: Option<tokio::time::Instant> = None;
    loop {
        if let Some(lock) = probe_running_daemon(root_dir).await {
            return Ok(lock);
        }
        let waited = started.elapsed();
        if waited >= wait_timeout
            && (waited >= DAEMON_LOAD_TIMEOUT || InstanceLock::claim("daemon", root_dir).is_some())
        {
            return Err(format!("Timed out waiting {waited:?} for background daemon to become ready"));
        }
        // One that is just quitting keeps the next from starting, so once may not be enough.
        if spawned.is_none_or(|at| at.elapsed() >= DAEMON_RESPAWN_AFTER) {
            spawn()?;
            spawned = Some(tokio::time::Instant::now());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Makes this process the one that shows the window, or has the one that does so already bring its
/// window to the front: then there is nothing left to do here (`None`).
///
/// Another window that is still opening can't be shown yet, and one that is closing can't be shown
/// any more, so this waits for either to get done.
pub fn claim_window(
    root_dir: &Path,
    lock: &DaemonLock,
    wake_call_id: Option<String>,
) -> Option<InstanceLock> {
    let started = std::time::Instant::now();
    loop {
        if let Some(instance) = InstanceLock::claim("gui", root_dir) {
            return Some(instance);
        }
        match request_open_window_on_daemon(lock, wake_call_id.clone()) {
            Ok(Some(_)) => {
                tracing::info!("Zalỏ GUI window is already open; activating existing window.");
                return None;
            }
            Ok(None) => {}
            Err(err) => tracing::debug!("{err}"),
        }
        if started.elapsed() >= WINDOW_HANDOVER_TIMEOUT {
            tracing::warn!("Another Zalỏ window neither opened nor closed.");
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Calls `POST /daemon/open-window` on a running daemon and grants foreground privilege to any
/// already-attached GUI PID before returning it. `None`: there is no window that can be shown.
pub fn request_open_window_on_daemon(
    lock: &DaemonLock,
    wake_call_id: Option<String>,
) -> Result<Option<u32>, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("Failed to build Tokio runtime for open-window: {e}"))?;

    rt.block_on(async {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .no_proxy()
            .build()
            .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

        // Read current guiPid first so we can grant AllowSetForegroundWindow BEFORE the WS push arrives.
        if let Ok(resp) = client
            .get(format!("{}/daemon/health", lock.http_base_url()))
            .bearer_auth(&lock.token)
            .send()
            .await
        {
            if let Ok(health) = resp.json::<DaemonHealthDto>().await {
                if let Some(pid) = health.gui_pid {
                    allow_set_foreground_window(pid);
                }
            }
        }

        let resp = client
            .post(format!("{}/daemon/open-window", lock.http_base_url()))
            .bearer_auth(&lock.token)
            .json(&serde_json::json!({ "wakeCallId": wake_call_id }))
            .send()
            .await
            .map_err(|e| format!("Failed to reach daemon /daemon/open-window: {e}"))?;
        let body: serde_json::Value = resp.json().await.unwrap_or_default();
        let gui_pid = body.get("guiPid").and_then(|v| v.as_u64()).map(|n| n as u32);
        if let Some(pid) = gui_pid {
            allow_set_foreground_window(pid);
        }
        Ok(gui_pid)
    })
}

/// Spawns a fresh GUI window process (`current_exe() --ui [--wake-call=<id>]`).
pub fn spawn_gui_process(wake_call_id: Option<&str>) -> Result<(), String> {
    let exe = crate::backend::updater::installed_exe_path()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--ui");
    if let Some(call_id) = wake_call_id.filter(|s| !s.trim().is_empty()) {
        cmd.arg(format!("--wake-call={call_id}"));
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn GUI window process: {e}"))?;
    reap_child_in_background(child);
    Ok(())
}

/// Compacts process heaps and trims the Windows working set of the headless daemon so idle
/// tray Working Set stays ~2–5 MB and Commit Size stays minimal.
pub(crate) fn trim_daemon_memory() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn GetProcessHeap() -> isize;
            fn GetProcessHeaps(number_of_heaps: u32, process_heaps: *mut isize) -> u32;
            fn HeapCompact(h_heap: isize, dw_flags: u32) -> usize;
            fn SetProcessWorkingSetSize(process: isize, minimum: usize, maximum: usize) -> i32;
        }
        // SAFETY: Standard Win32 kernel32 calls on our own process heaps & pseudo-handle.
        unsafe {
            let count = GetProcessHeaps(0, std::ptr::null_mut());
            if count > 0 && count <= 256 {
                let mut heaps = vec![0isize; count as usize];
                let got = GetProcessHeaps(count, heaps.as_mut_ptr());
                for &h in heaps.iter().take(got as usize) {
                    if h != 0 {
                        HeapCompact(h, 0);
                    }
                }
            } else {
                let h = GetProcessHeap();
                if h != 0 {
                    HeapCompact(h, 0);
                }
            }
            SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }
    // glibc: return freed heap pages (top of heap and free chunks) to the kernel, lowering RSS.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim has no preconditions; it only releases unused allocator memory.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Runs the headless resident tray daemon (`zalom3ui-windows.exe --daemon`).
///
/// Never initializes GPUI, Direct3D 11, or DirectWrite. On Windows, the calling thread runs a
/// lightweight Win32 `GetMessageW` message pump so `tray-icon` receives clicks and context-menu
/// events cleanly; on non-Windows, it blocks until `DaemonCommand::Quit` finishes cleanup.
pub fn run_daemon_main(root_dir: Option<PathBuf>) -> Result<(), String> {
    let root_dir = root_dir.unwrap_or_else(resolve_app_root_dir);
    let _ = std::fs::create_dir_all(&root_dir);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(6)
        .thread_keep_alive(Duration::from_secs(15))
        .enable_all()
        .thread_name("zalo-daemon-rt")
        .build()
        .map_err(|e| format!("Failed to build daemon Tokio runtime: {e}"))?;

    let settings = Arc::new(SettingsStore::open(&root_dir));
    let core = Arc::new(CoreManager::new(root_dir.clone(), Arc::clone(&settings)));
    let relay = Arc::new(RelayManager::new(Arc::clone(&core), Arc::clone(&settings)));
    let scheduler = Arc::new(SchedulerStore::open(&root_dir));
    let presence = Arc::new(PresenceState::new());
    // Headless daemon starts with no focused window so incoming messages notify immediately.
    presence.set_window_focused(false);

    let media_cache = Arc::new(MediaCache::new(root_dir.join("media_cache")));
    let (event_tx, _) = broadcast::channel::<BackendEvent>(256);
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<DaemonCommand>();

    let _rt_guard = rt.enter();

    // Start EmbeddedCore (if on-device) and background loops.
    if let Err(err) = core.start() {
        tracing::error!("Daemon failed to start EmbeddedCore: {err}");
    }
    let _event_loop = spawn_event_loop(
        Arc::clone(&core),
        Arc::clone(&presence),
        event_tx.clone(),
    );
    let _sched_loop = spawn_scheduler_loop(
        Arc::clone(&core),
        Arc::clone(&scheduler),
        Arc::clone(&presence),
        event_tx.clone(),
    );
    let relay_autostart = Arc::clone(&relay);
    rt.spawn(async move {
        relay_autostart.maybe_autostart().await;
    });

    // Start local loopback HTTP/1.1 + WS IPC server and write daemon.lock.
    let ipc_handle = rt.block_on(start_daemon_ipc(
        root_dir.clone(),
        Arc::clone(&core),
        Arc::clone(&settings),
        Arc::clone(&relay),
        Arc::clone(&scheduler),
        Arc::clone(&presence),
        Arc::clone(&media_cache),
        event_tx.clone(),
        cmd_tx.clone(),
    ))?;
    let ipc_state = ipc_handle.state.clone();

    // Ensure the Win32 thread message queue exists before any async task can call PostThreadMessageW.
    ensure_win32_message_queue();

    // Spawn the OS system tray strictly on the main thread (TrayHandle is !Send).
    let tray: Option<TrayHandle> = spawn_system_tray(event_tx.clone());

    // Track main thread ID so the async supervisor can wake Win32 GetMessageW on tray updates or Quit.
    let main_thread_id = current_win32_thread_id();
    let (tray_update_tx, tray_update_rx) = std::sync::mpsc::channel::<MainThreadSignal>();

    // Background supervisor: handles tray actions, incoming call wakes, unread badge updates,
    // and coordinated graceful shutdown.
    let mut ev_rx = event_tx.subscribe();
    let core_sup = Arc::clone(&core);
    let relay_sup = Arc::clone(&relay);
    let ipc_state_sup = ipc_state.clone();

    rt.spawn(async move {
        // Trim daemon heaps/working set 10s after boot once initial core sync settles.
        tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            trim_daemon_memory();
        });

        let mut badge_tick = tokio::time::interval(Duration::from_secs(2));
        badge_tick.tick().await;

        // On Unix, catch SIGTERM / SIGINT so logout, `pkill`, or systemd shutdown triggers the
        // same graceful flush + `daemon.lock` cleanup as `/daemon/quit`.
        #[cfg(unix)]
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        #[cfg(unix)]
        let mut sigint =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).ok();

        let mut gui_was_attached = ipc_state_sup.attached_gui_pid().is_some();
        let mut shutdown_requested = false;
        while !shutdown_requested {
            #[cfg(unix)]
            let sigterm_fut = async {
                match sigterm.as_mut() {
                    Some(s) => {
                        s.recv().await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            #[cfg(unix)]
            let sigint_fut = async {
                match sigint.as_mut() {
                    Some(s) => {
                        s.recv().await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            #[cfg(not(unix))]
            let sigterm_fut = std::future::pending::<()>();
            #[cfg(not(unix))]
            let sigint_fut = std::future::pending::<()>();

            tokio::select! {
                _ = sigterm_fut => {
                    tracing::info!("Daemon received SIGTERM; shutting down gracefully");
                    shutdown_requested = true;
                }
                _ = sigint_fut => {
                    tracing::info!("Daemon received SIGINT; shutting down gracefully");
                    shutdown_requested = true;
                }
                ev = ev_rx.recv() => {
                    match ev {
                        Ok(BackendEvent::TrayAction(cmd)) => match cmd {
                            TrayCommand::ShowWindow => {
                                activate_or_spawn_gui(&ipc_state_sup, None);
                            }
                            TrayCommand::TogglePause => {
                                // Not awaited: a server that doesn't answer would hold up the tray.
                                let state = ipc_state_sup.clone();
                                tokio::spawn(async move {
                                    toggle_core_pause(&state.core, &state.presence).await;
                                });
                            }
                            TrayCommand::Quit => {
                                shutdown_requested = true;
                            }
                        },
                        Ok(BackendEvent::IncomingCallWake { call_id, .. }) => {
                            activate_or_spawn_gui(&ipc_state_sup, Some(call_id));
                        }
                        Ok(BackendEvent::NotificationClicked { chat }) => {
                            open_from_notification(&ipc_state_sup, chat);
                        }
                        Ok(BackendEvent::ZaloRaw(_)) => {
                            notify_tray_update(&tray_update_tx, main_thread_id, &ipc_state_sup);
                        }
                        Ok(_) => {}
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(DaemonCommand::OpenWindow { wake_call_id }) => {
                            activate_gui(&ipc_state_sup, wake_call_id);
                        }
                        Some(DaemonCommand::Quit) | None => {
                            shutdown_requested = true;
                        }
                    }
                }
                _ = badge_tick.tick() => {
                    notify_tray_update(&tray_update_tx, main_thread_id, &ipc_state_sup);
                    let attached = ipc_state_sup.attached_gui_pid().is_some();
                    if gui_was_attached && !attached {
                        trim_daemon_memory();
                    }
                    gui_was_attached = attached;
                }
            }
        }

        // Coordinated Quit All: arm exit backstop, ask GUI to flush & exit, stop relay & core.
        spawn_exit_watchdog(Duration::from_secs(10));
        if ipc_state_sup.attached_gui_pid().is_some() {
            ipc_state_sup.push_to_gui(DaemonPush::Quit);
            // It may wait a moment for what it is still sending.
            for _ in 0..40 {
                if ipc_state_sup.attached_gui_pid().is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        let _ = relay_sup.stop_server().await;
        let _ = core_sup.stop();
        ipc_handle.shutdown().await;
        let _ = tray_update_tx.send(MainThreadSignal::Quit);
        post_win32_quit(main_thread_id);
    });

    // Run platform message loop until shutdown completes, then drop TrayHandle cleanly.
    drop(_rt_guard);
    run_platform_tray_loop(tray.as_ref(), tray_update_rx);
    drop(tray);
    rt.shutdown_timeout(Duration::from_secs(2));
    Ok(())
}

enum MainThreadSignal {
    UpdateTray {
        unread: usize,
        note: Option<String>,
    },
    Quit,
}

/// Brings the open window to the front; false if there is none.
fn activate_gui(state: &DaemonIpcState, wake_call_id: Option<String>) -> bool {
    let Some(gui_pid) = state.open_gui_pid() else {
        return false;
    };
    allow_set_foreground_window(gui_pid);
    state.push_to_gui(DaemonPush::ActivateWindow { wake_call_id });
    true
}

fn activate_or_spawn_gui(state: &DaemonIpcState, wake_call_id: Option<String>) {
    if !activate_gui(state, wake_call_id.clone()) {
        spawn_gui(wake_call_id.as_deref());
    }
}

/// Shows the window, on the chat that a clicked notification was about.
fn open_from_notification(state: &DaemonIpcState, chat: Option<ThreadRef>) {
    if let Some(gui_pid) = state.open_gui_pid() {
        allow_set_foreground_window(gui_pid);
    }
    if !state.notification_clicked(chat) {
        spawn_gui(None);
    }
}

fn spawn_gui(wake_call_id: Option<&str>) {
    if let Err(err) = spawn_gui_process(wake_call_id) {
        tracing::error!("Daemon failed to spawn GUI process: {err}");
    }
}

async fn toggle_core_pause(core_mgr: &CoreManager, presence: &PresenceState) {
    let paused = presence.connection_state().eq_ignore_ascii_case("paused");
    let endpoint = if paused {
        "/api/listener/resume"
    } else {
        "/api/listener/pause"
    };
    match core_mgr.api("POST", endpoint, None).await {
        Ok((200..300, _)) => {}
        Ok((status, _)) => tracing::warn!("{endpoint} was refused: HTTP {status}"),
        Err(err) => tracing::warn!("{endpoint} failed: {err}"),
    }
}

/// What the tray icon says about the session: nothing if all is well.
fn tray_note(connection_state: &str) -> Option<&str> {
    match connection_state {
        "" | "ready" => None,
        "paused" => Some("Paused"),
        "logged_out" | "awaiting_qr_scan" => Some("Sign in required"),
        "starting" | "logging_in" | "disconnected" => Some("Reconnecting…"),
        other => Some(other),
    }
}

fn notify_tray_update(
    tx: &std::sync::mpsc::Sender<MainThreadSignal>,
    main_thread_id: u32,
    ipc: &DaemonIpcState,
) {
    let unread = ipc.presence.unread_count(&ipc.settings.notification_rules_cached());
    let note = tray_note(&ipc.presence.connection_state()).map(str::to_string);
    let _ = tx.send(MainThreadSignal::UpdateTray { unread, note });
    post_win32_tray_wake(main_thread_id);
}

#[cfg(windows)]
const WM_APP_UPDATE_TRAY: u32 = 0x8000 + 1;

#[cfg(windows)]
fn current_win32_thread_id() -> u32 {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    // SAFETY: Standard Win32 kernel32 call with no preconditions.
    unsafe { GetCurrentThreadId() }
}

#[cfg(not(windows))]
fn current_win32_thread_id() -> u32 {
    0
}

#[cfg(windows)]
fn post_win32_tray_wake(thread_id: u32) {
    if thread_id == 0 {
        return;
    }
    #[link(name = "user32")]
    extern "system" {
        fn PostThreadMessageW(id_thread: u32, msg: u32, wparam: usize, lparam: isize) -> i32;
    }
    // SAFETY: Wakes GetMessageW on our daemon main thread to drain pending TrayHandle updates.
    unsafe {
        let _ = PostThreadMessageW(thread_id, WM_APP_UPDATE_TRAY, 0, 0);
    }
}

#[cfg(not(windows))]
fn post_win32_tray_wake(_thread_id: u32) {}

#[cfg(windows)]
fn post_win32_quit(thread_id: u32) {
    const WM_QUIT: u32 = 0x0012;
    if thread_id == 0 {
        return;
    }
    #[link(name = "user32")]
    extern "system" {
        fn PostThreadMessageW(id_thread: u32, msg: u32, wparam: usize, lparam: isize) -> i32;
    }
    // SAFETY: Posts WM_QUIT to our own daemon main thread so GetMessageW exits cleanly.
    unsafe {
        let _ = PostThreadMessageW(thread_id, WM_QUIT, 0, 0);
    }
}

#[cfg(not(windows))]
fn post_win32_quit(_thread_id: u32) {}

#[cfg(windows)]
#[repr(C)]
struct Win32Point {
    x: i32,
    y: i32,
}

#[cfg(windows)]
#[repr(C)]
struct Win32Msg {
    hwnd: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Win32Point,
    lprivate: u32,
}

#[cfg(windows)]
fn ensure_win32_message_queue() {
    #[link(name = "user32")]
    extern "system" {
        fn PeekMessageW(
            lp_msg: *mut Win32Msg,
            hwnd: isize,
            min: u32,
            max: u32,
            remove_msg: u32,
        ) -> i32;
    }
    // SAFETY: Standard Win32 PeekMessageW with PM_NOREMOVE (0) creates the thread queue if absent.
    unsafe {
        let mut msg: Win32Msg = std::mem::zeroed();
        let _ = PeekMessageW(&mut msg, 0, 0, 0, 0);
    }
}

#[cfg(not(windows))]
fn ensure_win32_message_queue() {}

#[cfg(windows)]
fn run_platform_tray_loop(
    tray: Option<&TrayHandle>,
    rx: std::sync::mpsc::Receiver<MainThreadSignal>,
) {
    #[link(name = "user32")]
    extern "system" {
        fn GetMessageW(lp_msg: *mut Win32Msg, hwnd: isize, min: u32, max: u32) -> i32;
        fn TranslateMessage(lp_msg: *const Win32Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Win32Msg) -> isize;
    }
    // SAFETY: Standard Win32 message pump for tray-icon's hidden notification window.
    unsafe {
        let mut msg: Win32Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            if msg.message == WM_APP_UPDATE_TRAY {
                let mut quit = false;
                while let Ok(sig) = rx.try_recv() {
                    match sig {
                        MainThreadSignal::UpdateTray { unread, note } => {
                            if let Some(t) = tray {
                                t.update_status(unread, note.as_deref());
                            }
                        }
                        MainThreadSignal::Quit => {
                            quit = true;
                            break;
                        }
                    }
                }
                if quit {
                    break;
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }
}

#[cfg(not(windows))]
fn run_platform_tray_loop(
    tray: Option<&TrayHandle>,
    rx: std::sync::mpsc::Receiver<MainThreadSignal>,
) {
    while let Ok(sig) = rx.recv() {
        match sig {
            MainThreadSignal::UpdateTray { unread, note } => {
                if let Some(t) = tray {
                    t.update_status(unread, note.as_deref());
                }
            }
            MainThreadSignal::Quit => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::daemon_client::{tests::spawn_test_ipc, DaemonClient};
    use crate::backend::stand_in_core::eventually;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn probe_running_daemon_finds_live_ipc_and_rejects_stale_lock() {
        let dir = temp_dir("zalo-daemon-probe");
        assert!(probe_running_daemon(&dir).await.is_none());

        let settings = Arc::new(SettingsStore::open(&dir));
        let core = Arc::new(CoreManager::new(dir.clone(), Arc::clone(&settings)));
        let _ = core.start();
        let relay = Arc::new(RelayManager::new(Arc::clone(&core), Arc::clone(&settings)));
        let scheduler = Arc::new(SchedulerStore::open(&dir));
        let presence = Arc::new(PresenceState::new());
        let media_cache = Arc::new(MediaCache::new(dir.join("media_cache")));
        let (event_tx, _) = broadcast::channel(32);
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();

        let handle = start_daemon_ipc(
            dir.clone(),
            Arc::clone(&core),
            settings,
            relay,
            scheduler,
            presence,
            media_cache,
            event_tx,
            cmd_tx,
        )
        .await
        .unwrap();

        let probed = probe_running_daemon(&dir).await;
        assert_eq!(probed, Some(handle.lock.clone()));

        core.stop().unwrap();
        handle.shutdown().await;
        assert!(probe_running_daemon(&dir).await.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_daemon_that_did_not_stay_is_started_again() {
        let dir = temp_dir("zalo-daemon-again");
        let starts = tokio::sync::Semaphore::new(0);
        let find = find_or_start_daemon(&dir, Duration::from_secs(20), || {
            starts.add_permits(1);
            Ok(())
        });
        // The first one gives way to another that was about to quit.
        let second = async {
            let _ = starts.acquire_many(2).await.unwrap();
            spawn_test_ipc(&dir).await
        };
        let (found, (daemon, _commands)) = tokio::join!(find, second);
        assert_eq!(found.unwrap(), daemon.lock);
        daemon.state.core.stop().unwrap();
        daemon.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_second_window_opens_once_the_first_is_closed() {
        let dir = temp_dir("zalo-claim-window");
        let (daemon, mut commands) = spawn_test_ipc(&dir).await;
        let open_window = || {
            let (dir, lock) = (dir.clone(), daemon.lock.clone());
            tokio::task::spawn_blocking(move || claim_window(&dir, &lock, None).is_some())
        };
        // A window that is closing has left the daemon already.
        let closing = InstanceLock::claim("gui", &dir).unwrap();
        let second = open_window();
        commands.recv().await.expect("the first one would be shown if it could");
        assert!(!second.is_finished());
        drop(closing);
        assert!(second.await.unwrap());

        // One that is open is shown instead.
        assert!(wait_for_instances_to_exit(&dir, Duration::from_secs(5)));
        let _open = InstanceLock::claim("gui", &dir).unwrap();
        let window = DaemonClient::new(dir.clone(), daemon.lock.clone());
        let connection = window.spawn_ws_loop(broadcast::channel(8).0, Arc::new(PresenceState::new()));
        eventually("the window is open", || daemon.state.open_gui_pid().is_some()).await;
        while commands.try_recv().is_ok() {}
        assert!(!open_window().await.unwrap());
        assert_eq!(commands.recv().await, Some(DaemonCommand::OpenWindow { wake_call_id: None }));

        connection.abort();
        daemon.state.core.stop().unwrap();
        daemon.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_cli_mode_covers_all_flags() {
        assert_eq!(parse_cli_mode::<_, &str>([]), CliMode::Default);
        assert_eq!(parse_cli_mode(["--daemon"]), CliMode::Daemon);
        assert_eq!(parse_cli_mode(["--quit-daemon"]), CliMode::QuitDaemon);
        assert_eq!(parse_cli_mode(["--minimized"]), CliMode::Minimized);
        assert_eq!(parse_cli_mode(["-m"]), CliMode::Minimized);
        assert_eq!(parse_cli_mode(["--tray"]), CliMode::Minimized);
        assert_eq!(
            parse_cli_mode(["--ui"]),
            CliMode::Ui { wake_call_id: None }
        );
        assert_eq!(
            parse_cli_mode(["--ui", "--wake-call=call-99"]),
            CliMode::Ui {
                wake_call_id: Some("call-99".to_string())
            }
        );
        assert_eq!(
            parse_cli_mode(["--single-process", "--minimized"]),
            CliMode::SingleProcess {
                start_minimized: true
            }
        );
        // --quit-daemon takes precedence over other flags.
        assert_eq!(
            parse_cli_mode(["--daemon", "--quit-daemon"]),
            CliMode::QuitDaemon
        );
        assert_eq!(
            parse_cli_mode(["--relaunch-after-update"]),
            CliMode::RelaunchAfterUpdate
        );
    }

    #[test]
    fn wait_for_instances_to_exit_tracks_held_locks() {
        let root = std::env::temp_dir().join(format!("zalo-relaunch-{}", std::process::id()));
        assert!(wait_for_instances_to_exit(&root, Duration::from_millis(10)));
        let held = InstanceLock::claim("gui", &root).unwrap();
        assert!(!wait_for_instances_to_exit(&root, Duration::from_millis(300)));
        drop(held);
        assert!(wait_for_instances_to_exit(&root, Duration::from_millis(10)));
    }

    /// The window starts a new daemon when its own went away; that one must not hold on to the
    /// window's lock once the window is closed.
    #[cfg(unix)]
    #[test]
    fn processes_started_by_an_instance_do_not_keep_its_lock() {
        let root = std::env::temp_dir().join(format!("zalo-lock-child-{}", std::process::id()));
        let held = InstanceLock::claim("gui", &root).unwrap();
        assert!(InstanceLock::claim("gui", &root).is_none());
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        drop(held);
        // Other tests start processes too, which have a copy for a moment.
        let free = wait_for_instances_to_exit(&root, Duration::from_secs(5));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(free);
    }

    #[test]
    fn scoped_instance_name_separates_roles_and_dirs() {
        let a = Path::new("/tmp/zalo-installed");
        let b = Path::new("/tmp/zalo-portable");
        let daemon_a = scoped_instance_name("daemon", a);
        let gui_a = scoped_instance_name("gui", a);
        let daemon_b = scoped_instance_name("daemon", b);
        assert_eq!(daemon_a, scoped_instance_name("daemon", a));
        assert_ne!(daemon_a, gui_a);
        assert_ne!(daemon_a, daemon_b);
        assert!(daemon_a.starts_with("com.zalom3ui.windows.daemon."));
    }
}
