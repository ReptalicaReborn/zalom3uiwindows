//! Message composer (`ChatScreen.kt` bottom bar) — GPUI port in progress.

use gpui_kit::{div, AnyElement, Context, IntoElement, Window};

use crate::models::ThreadSummary;
use crate::ui::theme::M3Palette;
use crate::ui::{Message, ZaloApp};

/// The composer for the open chat: `+` button, the rounded field (reply preview, emoji and sticker
/// buttons inside), send / mic button, and the panel drawer (attachments, stickers, emoji, contact).
pub fn view_composer(
    app: &ZaloApp,
    thread: &ThreadSummary,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let _ = (app, thread, p, window, cx, Message::Noop);
    div().into_any_element()
}
