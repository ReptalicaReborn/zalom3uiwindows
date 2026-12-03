//! Dialogs and the app lock screen — GPUI port in progress.

use gpui_kit::{div, AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window};

use crate::ui::theme::M3Palette;
use crate::ui::{Message, ZaloApp};
use crate::ui::ActiveModal;

/// The app lock (PIN) screen.
pub fn view_app_lock(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let _ = (app, p, window, cx, Message::Noop);
    div().size_full().flex().items_center().justify_center().child("Locked (porting to GPUI)").into_any_element()
}

/// The dialog layer for `modal`. `progress` runs 0→1 while it enters and 1→0 while it exits
/// (after `app.active_modal` was cleared, `modal` is the last one shown).
pub fn view_modal(
    app: &ZaloApp,
    modal: &ActiveModal,
    p: &M3Palette,
    progress: f32,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let _ = (app, modal, p, progress, window, cx);
    div().into_any_element()
}
