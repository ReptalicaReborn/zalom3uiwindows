# Zalỏ for Windows

**Zalỏ for Windows** is a **100% pure-Rust, zero-WebView2** native Windows desktop client for a **personal Zalo account** with the same **Material 3 Expressive (M3E)** UI as [Zalỏ for Android](https://github.com/ReptalicaReborn/zalom3ui).

It embeds the exact same Rust core (`zalo-proto`, `zalo-media`, `zalo-server`) from [`ReptalicaReborn/zalom3ui`](https://github.com/ReptalicaReborn/zalom3ui) inside a single native [GPUI](https://gpui.rs) executable (Direct3D 11 + DirectWrite on Windows) running in a **2-process Eco Tray architecture** (headless background tray daemon + on-demand GPUI window) — **no WebView2, no Electron, no Node.js, and no JVM**.

> [!WARNING]
> This is **unofficial**. It is not affiliated with or endorsed by Zalo/VNG, and using it is against Zalo's Terms of Service. Use a secondary account if you can, and expect it to break if Zalo changes its web protocol.

## Architecture & Ultra-Low Resource Usage

```
 ┌─────────── zalom3ui-windows.exe --daemon (Headless Tray Resident, < 15 MB Commit) ──────────┐
 │  Zero GPUI · Zero D3D11 · Zero DirectWrite (/DELAYLOAD:d3d11,dxgi,dcomp,dwrite)             │
 │  ├─ EmbeddedCore (zalo-server) ─────────────────────────► Zalo Web HTTPS / WS / zrtc        │
 │  ├─ System Tray + Dynamic Unread Badge + Native Toasts + Pure-Rust Chime                    │
 │  ├─ Background Scheduler (Scheduled Messages & Reminders) + Encrypted Backup / Export       │
 │  ├─ Optional Android Relay Server (/api/*, /ws, /ws/call-audio + Scannable QR) ◄── Android  │
 │  └─ Authenticated Loopback IPC (127.0.0.1:0 + 256-bit Bearer Token + Origin CSRF Guard)     │
 └────────────────────────────────────────────▲────────────────────────────────────────────────┘
                                              │ Local HTTP/1.1 + WS (exits to 0 MB when closed!)
 ┌─────────────────── zalom3ui-windows.exe --ui (Spawnable GPUI Window) ───────────────────────┐
 │  Native GPUI M3E UI (Direct3D 11 + DirectWrite, spring-based M3 Expressive motion)          │
 │  ├─ 32 MiB GPU PictureStore + Shared Disk MediaCache                                        │
 │  ├─ Inline Voice Player (symphonia + cpal, 1×/1.5×/2× + seek + auto-play next)              │
 │  ├─ Native Call Media (cpal WASAPI + pure-Rust mousiki Opus + OpenH264 over /ws/call-audio) │
 │  └─ Windows Hello Prompt, Lightbox (Copy/Zoom/Gallery), Clipboard & Win32 File Dialogs      │
 └─────────────────────────────────────────────────────────────────────────────────────────────┘
```

## Windows 11 Footprint (GPUI `--release`)

| Metric | Official Zalo PC (Electron) | **Zalỏ for Windows (2-Process GPUI)** |
| :--- | :--- | :--- |
| **Active browsing Working Set** | ~1,800 – 1,975 MB | **~105 – 138 MB** *(32 MiB GPU picture budget)* |
| **Eco Tray Working Set** | ~1,000+ MB (background Chromium) | **~2 – 5 MB** *(GUI exits completely; daemon trimmed)* |
| **Eco Tray Commit Size** | ~1,100+ MB | **~7 – 13 MB** *(zero D3D11/DirectWrite in daemon via `/DELAYLOAD`)* |
| **Processes (Tray / Active)** | 7 / 7 Chromium processes | **1 (Daemon) / 2 (Daemon + GUI)** from one `.exe` |
| **Runtime dependencies** | Chromium + Node.js | **Zero** *(no WebView2, no VC++ Redistributable DLLs)* |

- **Android-like motion**: Material 3 Expressive springs (GPUI's spring physics keep velocity when interrupted): ripples and state layers on every surface, buttons and chips that morph shape while pressed, spring switches, dialogs/sheets/menus that animate in *and* out, shared-axis page transitions, a growing chat-info drawer, rising new messages, M3E loading indicator and wavy progress. *Settings → Appearance → Ultra expressive* switches to the bouncier expressive spring scheme; *Reduced motion* (or Windows' "Animation effects" off) turns motion off.
- **Fast on long chats**: the conversation is a virtualized list (only visible rows are laid out and drawn), and nothing redraws on plain mouse moves.
- **Zero WebView2**: Single multi-mode `.exe` (`--daemon`, `--minimized`, `--ui`, `--quit-daemon`, `--single-process`) — zero `msedgewebview2.exe` background processes ever spawned.
- **Built-in Android Relay with Scannable QR**: Zalo only allows one web login per account. Enable *Settings → Connection → Relay to Android* to share your Windows app's live Zalo session with **Zalỏ Android** simultaneously over LAN or Tailscale — scan the pairing QR code (`zalom3ui://connect?url=...&token=...`) with your phone's camera to connect in one tap.

## Features

- **Material 3 Expressive UI Parity**:
  - Adaptive two-pane desktop split view (`340px` chat list + conversation pane + collapsible `320px` info drawer; collapses cleanly on narrow windows).
  - All 7 built-in M3E accents (**Ultramarine**, **ReptDoc Gold** dark warm theme with `GoldShapes`, **Crimson**, **Forest**, **Plum**, **Teal**, **Slate**) + **Windows System Accent** dynamic color (reads Windows DWM `AccentColor`), Light/Dark/System, **Pure Black (AMOLED)**, tinted chat backgrounds, per-chat accent overrides, Reduced Motion, and the 5-click **4x faster mode** Easter egg.
  - Grouped expressive message bubbles (`20px`/`4px` corners in 5-min runs), SVG `DeliveryIcon` checkmarks, `ExpressiveSettingsGroup` stacked cards (`24px`/`6px`), connected pill filter bar, `ContainedLoadingIndicator`, `LinearWavyProgressIndicator`, and `Cookie9Sided` login hero.
- **Full Messaging & Native Desktop Ergonomics**:
  - QR login, pinned/muted/unread chats, chats hidden in Zalo stay hidden until you type their Zalo PIN in the search, Vietnamese diacritics-folding search (`"duc"` finds `"Đức"`), global & in-chat search (`Ctrl+K`, `Ctrl+F`), replies, reactions (standard + custom emoji/text), recalls, forwards (single & multi-select), `@mentions`, group polls, OA/ZNS cards with one-click OTP copy, stickers, emoji, **inline voice note playback** (pure-Rust `symphonia` AAC/M4A/MP3/WAV/OGG + `cpal`, `1×`/`1.5×`/`2×` speed, click-to-seek, auto-play next) & voice recording, 2–9 photo album grids, drag-and-drop uploads, `Ctrl+V` clipboard image paste (`arboard`), native Win32 file dialogs (`rfd`), upgraded fullscreen media lightbox (**Copy image**, `←`/`→` gallery navigation, `1×`–`3×` zoom), `--minimized` startup to Eco Tray, pure-Rust notification chime, Win32 taskbar flash, and **Windows Hello** + PIN App Lock.
- **Native 1:1 Voice & Video Calls**:
  - Native Windows WASAPI microphone/speaker (`cpal`) + pure-Rust Opus VOIP (`mousiki`, 16 kHz / Wideband, 16-bit wrapping `JitterBuffer` + PLC) + bundled OpenH264 Annex B video decode/encode (`openh264`) over `EmbeddedCore`'s zrtc/SRTP UDP media engine (and over `/ws/call-audio` in 2-process & Remote Server modes), with inline 1:1 Call-back buttons, device pickers, and optional local WAV call recording.
- **Friends, Groups, History Sync & Updates**:
  - Friend requests (received & sent), find by phone, aliases, block/unblock, create/rename/leave groups, role-aware member locks, members & deputies, invite links, group board notes, **Sync messages from phone**, and an **in-app GitHub Releases updater** with SHA-256 checksum verification (*Settings → Account*).
- **Settings → Extras (all off by default)**:
  - Keep recalled messages, read without sending "seen", don't send "typing…", hide on screen (previews/messages/avatars/names), double-click to react ❤️, custom reactions, saved messages, Zalo chat labels, `/` quick replies, private chat notes & reminders, message translation, keyword & `@mention` alerts in muted chats, quiet hours + VIPs + message requests, recent/favorite/My stickers, scheduled messages, call recording, chat export (`.txt` / `.html` / `.json` / `.zip` with photos), chat wallpapers, data saver, encrypted backup & restore (`.zalobak`), and Developer logs (Performance monitor, Call/Replay/Socket/Startup logs).
- **Remote Server Mode**:
  - Can also connect as a lightweight native M3E desktop client to a standalone `zalom3ui-server` running elsewhere. The Zalo login stays on that server, so the app can't find out which chats are hidden in Zalo and shows them all; it says so above the chat list.

## Building from Source

### Prerequisites
- [Rust](https://rustup.rs/) (stable) — **no Node.js, npm, or WebView2 required**
- On Windows: Microsoft C++ Build Tools (MSVC)
- On Windows: release builds compile GPUI's HLSL shaders with `fxc.exe` from the Windows SDK (installed with the C++ Build Tools)
- On Linux: see [Linux](#linux) below (no GTK needed)

### Build & Test

```bash
# Run all unit & integration tests (EmbeddedCore, Relay, Opus, OpenH264, Backup, Export, Scheduler, M3E Theme)
cargo test

# Run the native desktop app
cargo run --release

# Build optimized standalone executable
cargo build --release --bin zalom3ui-windows
```

### Demo Mode (UI development)

`ZALO_DEMO=1 cargo run` starts with sample chats instead of a Zalo session, so every screen can be
seen and screenshotted. `ZALO_DEMO_VIEW` opens a specific screen (`chat`, `info`, `settings:appearance`,
`modal:contacts`, `call:incoming`, … — see `src/ui/demo.rs`), `ZALO_DEMO_SIZE=420x760` the narrow
layout and `ZALO_DEMO_DARK=1` the dark theme.

### Portable Mode
Create an empty file named `portable.flag` next to `zalom3ui-windows.exe` to store all session data, cache, and settings in a `data/` folder beside the executable instead of `%LOCALAPPDATA%\Zalom3UI`.

## Linux

The same code base runs natively on Linux (x86_64 / aarch64): GPUI renders through Vulkan on
Wayland or X11. The platform features work like this:

| Feature | Linux implementation |
| :--- | :--- |
| System tray + unread badge | `ksni` StatusNotifierItem over D-Bus (no GTK / libappindicator). KDE, XFCE, Cinnamon, etc. show it as-is; **GNOME needs the AppIndicator extension** (`gnome-shell-extension-appindicator` on Fedora, `gnome-shell-extension-appindicator` / "AppIndicator and KStatusNotifierItem Support" elsewhere). Without a tray host the app runs normally, just without the icon. |
| Start at login | `~/.config/autostart/zalom3ui.desktop` |
| System accent color | XDG Desktop Portal `org.freedesktop.appearance accent-color`, falling back to GNOME's `accent-color` |
| Notifications | freedesktop notifications over D-Bus (`zbus`); a click opens the chat |
| File dialogs | XDG Desktop Portal (`rfd`) |
| App lock | PIN only (Windows Hello isn't available) |
| Data folder | `~/.local/share/Zalom3UI` (or `data/` beside the binary with `portable.flag`) |
| Daemon memory trim | `malloc_trim` |
| Updater | checks GitHub Releases for a `*linux*.tar.gz` / `.AppImage` asset, verifies its SHA-256 and opens its folder (no self-replace) |

### Build dependencies

```bash
# Fedora
sudo dnf install gcc gcc-c++ pkgconf alsa-lib-devel libxkbcommon-devel libxkbcommon-x11-devel \
    wayland-devel fontconfig-devel freetype-devel libX11-devel libxcb-devel dbus-devel vulkan-loader-devel
# Debian / Ubuntu
sudo apt install build-essential pkg-config libasound2-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libwayland-dev libfontconfig-dev libx11-xcb-dev libdbus-1-dev libvulkan1
```

Rust ≥ 1.98 is required. On Fedora Silverblue, or to keep your system clean, build inside a
`toolbox create zalo-dev` container instead.

### Build & install (per user, no root)

```bash
cargo build --release
packaging/linux/install.sh          # → ~/.local/bin/zalom3ui + app launcher + icons
packaging/linux/install.sh --uninstall
```

Then start **Zalỏ** from your app launcher, or run `zalom3ui`. The CLI flags are the same as on
Windows (`--minimized`, `--daemon`, `--quit-daemon`, `--single-process`, `--ui`).

## CI / Releases
GitHub Actions (`.github/workflows/ci.yml`) runs the Linux tests (`cargo test --lib` + `cargo check --bins`), uploads a `zalom3ui-linux-x86_64.tar.gz` bundle (binary + `install.sh` + launcher + icons), and runs a native `windows-latest` release build uploading:
- `zalom3ui-windows-nsis` (`Zalo-Windows-Setup.exe` NSIS installer)
- `zalom3ui-windows-portable` (`zalom3ui-windows-portable.zip` standalone portable bundle with `portable.flag`)

### Publishing desktop updates

Zalỏ checks the latest stable GitHub Release about 20 seconds after its window opens and
every 6 hours while the window stays open. When a newer version is out, it downloads the matching bundle in the
background, verifies its SHA-256 checksum, and shows a **Restart to update** button in the chat
list header and in **Settings → Account**. Turn off **Download updates automatically** there to
only check on demand. Branch builds and pull requests only produce CI artifacts.

1. Bump the package version in `Cargo.toml` (for example, to `0.1.1`), set the release title
   under `[package.metadata.release]` (it must contain the `vX.Y.Z` tag), run
   `cargo check --bins` to refresh `Cargo.lock`, and merge both files into main.
2. Tag the merged commit with the matching stable version and push the tag,
   for example `git tag v0.1.1 && git push origin v0.1.1` from up-to-date main.
3. CI tests and packages Linux x86_64 and Windows x64, verifies the build
   checksums, then publishes the three bundles and a combined `SHA256SUMS.txt`.
   A failed build, checksum mismatch or mismatched version blocks publication.

**Restart to update** then installs the verified download and reopens Zalỏ:

- **Linux:** the new executable replaces the installed one (for example
  `~/.local/bin/zalom3ui`) in place.
- **Windows installer:** `Zalo-Windows-Setup.exe` runs silently and reopens the app.
- **Windows portable:** the new `zalom3ui-windows.exe` replaces the old one beside `portable.flag`.

Downloads without a published checksum, read-only install folders, AppImages and `cargo`
builds under `target/` aren't replaced automatically; Zalỏ opens the download instead.
