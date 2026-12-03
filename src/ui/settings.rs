//! Settings (`SettingsScreen.kt`) — GPUI port in progress.

use gpui_kit::{div, AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window};

use crate::ui::theme::M3Palette;
use crate::ui::{Message, ZaloApp};

/// The full-screen Settings page (category list or a subpage).
pub fn view_settings(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let _ = (app, p, window, cx, Message::Noop);
    div().size_full().flex().items_center().justify_center().child("Settings (porting to GPUI)").into_any_element()
}
