# Zalỏ for Windows

**Zalỏ for Windows** is a lightweight, third-party Windows desktop app for a **personal Zalo account** with the same **Material 3 Expressive (M3E)** UI as [Zalỏ for Android](https://github.com/ReptalicaReborn/zalom3ui).

It embeds the exact same Rust core (`zalo-proto`, `zalo-media`, `zalo-server`) from [`ReptalicaReborn/zalom3ui`](https://github.com/ReptalicaReborn/zalom3ui) directly **in-process** via Tauri v2 — no local HTTP port, no Node.js runtime, no bundled Chromium, and no bundled JVM.

> [!WARNING]
> This is **unofficial**. It is not affiliated with or endorsed by Zalo/VNG, and using it is against Zalo's Terms of Service. Use a secondary account if you can, and expect it to break if Zalo changes its web protocol.

## Architecture & Low Resource Usage

```
 ┌───────────────────────── zalom3ui-windows.exe (Single Process) ─────────────────────────┐
 │                                                                                         │
 │  Preact + Pure CSS M3E UI (Edge WebView2, ~68 kB gzipped)                               │
 │    └─ Destroyed automatically in Eco Tray Mode (~15–25 MB background RAM!)              │
 │                                                                                         │
 │  Rust Backend (always resident)                                                         │
 │    ├─ EmbeddedCore (zalo-server git dep, no axum/tower) ──► Zalo Web HTTPS / WS / zrtc  │
 │    ├─ Native Windows Toast Notifier + OTP Copy + Quiet Hours + Alerts                   │
 │    ├─ Background Scheduler (Scheduled Messages & Reminders)                             │
 │    ├─ CallMediaBridge (Opus 16 kHz + H.264 Annex B binary channel)                      │
 │    └─ Optional Android Relay Server (/api/*, /ws, /ws/call-audio + Scannable QR)        │
 │                                         ▲                                               │
 └─────────────────────────────────────────┼───────────────────────────────────────────────┘
                                           │ LAN / Tailscale (Bearer token)
                                   Zalỏ Android App
                             (Settings → Connection → Remote server)
```

- **Eco Tray Mode**: Closing the window unloads WebView2 completely while keeping the Rust core alive in the Windows system tray (~15–25 MB RAM, ~0% CPU). Clicking the tray icon, clicking a notification, or receiving an incoming call recreates the UI window in ~150 ms.
- **Built-in Android Relay with Scannable QR**: Zalo only allows one web login per account. Enable *Settings → Connection → Relay to Android* to share your Windows app's live Zalo session with **Zalỏ Android** simultaneously over LAN or Tailscale — scan the pairing QR code (`zalom3ui://connect?url=...&token=...`) with your phone's camera to connect in one tap.

## Features

- **Material 3 Expressive UI Parity**:
  - Adaptive two-pane desktop split view (`320–440px` chat list + conversation pane + collapsible info drawer; collapses cleanly on narrow windows).
  - All 7 built-in M3E accents (**Ultramarine**, **ReptDoc Gold** dark warm theme with `GoldShapes`, **Crimson**, **Forest**, **Plum**, **Teal**, **Slate**) + **Windows System Accent** dynamic color, Light/Dark/System, **Pure Black (AMOLED)**, tinted chat backgrounds, per-chat accent overrides, Reduced Motion, and the 5-tap **4x faster mode** Easter egg.
  - Grouped expressive message bubbles, `DeliveryIcon` checkmarks, `ExpressiveSettingsGroup` stacked cards, connected pill filter bar, `ContainedLoadingIndicator`, `LinearWavyProgressIndicator`, and `HorizontalFloatingToolbar`.
- **Full Messaging & Desktop Ergonomics**:
  - QR login, pinned/muted/unread chats, Vietnamese diacritics-folding search (`"duc"` finds `"Đức"`), global & in-chat search (`Ctrl+K`, `Ctrl+F`), replies, reactions (standard + custom emoji/text), recalls, forwards (single & multi-select), `@mentions`, group polls, OA/ZNS cards with one-click OTP copy, stickers, emoji, voice messages, drag-and-drop uploads, `Ctrl+V` clipboard image paste, and fullscreen media lightbox.
- **1:1 Voice & Video Calls**:
  - Hardware-accelerated WebCodecs Opus (16 kHz VOIP) + H.264 Annex B video over `EmbeddedCore`'s zrtc/SRTP UDP media engine, with OS echo cancellation / noise suppression / AGC, device pickers, self-view PiP, and optional call recording.
- **Friends, Groups & History Sync**:
  - Friend requests (received & sent), find by phone, aliases, block/unblock, create/rename/leave groups, members & deputies, invite links, group board notes, and **Sync messages from phone**.
- **Settings → Extras (all off by default)**:
  - Keep recalled messages, read without sending "seen", don't send "typing…", hide on screen (previews/messages/avatars/names), double-click to react ❤️, custom reactions, saved messages, Zalo chat labels, `/` quick replies, private chat notes & reminders, message translation, keyword & `@mention` alerts in muted chats, quiet hours + VIPs + message requests, recent/favorite/My stickers, scheduled messages, call recording, chat export (`.txt` / `.zip` with photos), chat wallpapers, data saver, encrypted backup & restore (`.zalobak`), and Developer logs (Performance monitor, Call/Replay/Socket/Startup logs).
- **Remote Server Mode**:
  - Can also connect as a thin M3E desktop client to a standalone `zalom3ui-server` running elsewhere.

## Building from Source

### Prerequisites
- [Rust](https://rustup.rs/) (stable)
- [Node.js](https://nodejs.org/) 22+
- On Windows: Microsoft C++ Build Tools (MSVC) and Edge WebView2 (preinstalled on Windows 10/11)
- On Linux (for development/tests): `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev pkg-config`

### Development & Tests

```bash
npm install

# Frontend typecheck, unit tests, and production bundle
npm run typecheck
npm test
npm run build

# Rust backend & EmbeddedCore / Relay / Backup / Scheduler tests
cd src-tauri && cargo test

# Launch desktop dev app
npm run tauri dev

# Build Windows NSIS installer (.exe)
npm run tauri build -- --bundles nsis
```

### Portable Mode
Create an empty file named `portable.flag` next to `zalom3ui-windows.exe` to store all session data, cache, and settings in a `data/` folder beside the executable instead of `%LOCALAPPDATA%\Zalom3UI`.

## CI / Releases
GitHub Actions (`.github/workflows/ci.yml`) runs both Linux test verification (`typecheck`, `vitest`, `vite build`, `cargo test`) and a native `windows-latest` build uploading:
- `zalom3ui-windows-nsis` (`.exe` installer)
- `zalom3ui-windows-portable` (standalone `.zip` with `portable.flag`)