# iced → GPUI migration: handoff

Branch `claude/sleepy-fermi-4es7gl`. The app builds and runs on GPUI (gpui-kit 0.12 / gpui-pre 0.3.15),
`cargo test --lib` passes (48). **Not yet built on Windows** (CI runs on `main`/PRs only).

## Done
- Foundation (`src/ui/`): `runtime.rs` (iced-compatible `Task` shim, effects, controlled text
  inputs), `update.rs` (controller, ported from iced almost verbatim), `mod.rs` (state, boot,
  dispatch, root view + transitions), `motion.rs` (M3 Expressive spring tokens, `enter`,
  `presence`), `widgets.rs` (Pressable ripple/state layer/shape morph, buttons, switch, slider,
  select, fields, dialog/sheet/menu/snackbar, loading indicator, wavy progress), `theme.rs`,
  `typography.rs`, `icons.rs` (inline SVGs via `AppAssets`), `demo.rs` (`ZALO_DEMO=1`).
- Screens ported by the swarm and merged: `composer.rs`, `settings.rs`, `modals.rs`, `login.rs`,
  `thread_list.rs`, `chat_info.rs`, `call_overlay.rs`.

## Remaining
1. **`src/ui/chat.rs` is still a stub** (conversation timeline). Spec: `git show f3fbede:src/ui/chat.rs`.
   It must call `composer::view_composer(...)`, render the timeline with `list(app.chat_list, ...)`
   (item index == display row index from `group_messages_for_display`, plus an optional trailing
   typing row; keep `app.chat_list_rows` in sync), handle load-older, the focused-message overlay,
   selection/search bars. The brief used for the swarm is reproduced in the session; key rules:
   only edit your file, use `widgets`/`motion`, verify with demo screenshots.
   (A stopped agent left an unreviewed, compiling draft in the local worktree
   `.claude/worktrees/agent-acabdb1f6405c74cd/src/ui/chat.rs`; it only exists in that container.)
2. Full visual pass after chat lands: every `ZALO_DEMO_VIEW`, wide + `ZALO_DEMO_SIZE=420x760`,
   light + `ZALO_DEMO_DARK=1`. Known nit: call overlay scrim looks faint.
3. Watch motion for real (screenshots were static): ripples, shape morph, springs, presences.
4. Windows: release build (needs `fxc.exe` from the Windows SDK), tray (GPUI owns the Win32 loop),
   eco tray mode (closes/reopens the window), IME with UniKey/EVKey Telex, then re-measure RAM
   for the README.

## Headless screenshots (Linux container)
```bash
apt-get install -y libxkbcommon-x11-dev libwayland-dev libfontconfig-dev libx11-xcb-dev mesa-vulkan-drivers xvfb imagemagick
cargo build --bin zalom3ui-windows
ZALO_DEMO=1 ZALO_DEMO_VIEW=chat xvfb-run -a -s "-screen 0 1180x760x24" \
  bash -c "target/debug/zalom3ui-windows & sleep 11; import -window root /tmp/chat.png; kill %1"
```
Needs Rust ≥ 1.98 (gpui-pre uses `str::trim_prefix`).
