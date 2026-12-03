//! Chat info drawer (`ChatInfoScreen.kt`) — GPUI port in progress.

use gpui_kit::{div, AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window};

use crate::ui::theme::M3Palette;
use crate::ui::{Message, ZaloApp};
use crate::models::ThreadSummary;

/// The chat info pane for `thread` (320px drawer on wide windows, full pane on narrow ones).
pub fn view_chat_info(
    app: &ZaloApp,
    thread: &ThreadSummary,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let _ = (app, thread, p, window, cx, Message::Noop);
    div().size_full().flex().items_center().justify_center().child("Chat info (porting to GPUI)").into_any_element()
}
