//! Chat list pane (`ThreadListScreen.kt`) — GPUI port in progress.

use gpui_kit::{div, AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window};

use crate::ui::theme::M3Palette;
use crate::ui::{Message, ZaloApp};

pub const GLOBAL_SEARCH_INPUT_ID: &str = "global-search";


/// Width of the chat list beside the open chat: about a third of the window, like `listPaneWidth` on tablets.
pub fn list_pane_width(window_width: f32) -> f32 {
    (window_width * 0.36).clamp(320.0, 440.0)
}

/// The chat list pane. `narrow`: the list fills the window (single-pane layout).
pub fn view_thread_list(
    app: &ZaloApp,
    p: &M3Palette,
    narrow: bool,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let _ = (app, p, narrow, window, cx, Message::Noop);
    div().size_full().flex().items_center().justify_center().child("Chats (porting to GPUI)").into_any_element()
}
