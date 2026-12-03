//! Call screen overlay — GPUI port in progress.

use gpui_kit::{div, AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window};

use crate::ui::theme::M3Palette;
use crate::ui::{Message, ZaloApp};

/// The incoming / outgoing / connected call overlay, if a call is active.
pub fn view_call_overlay(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> Option<AnyElement> {
    let _ = (app, p, window, cx, Message::Noop);
    None
}
