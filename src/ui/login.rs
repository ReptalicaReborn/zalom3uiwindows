//! Login screen (`LoginScreen.kt`) — GPUI port in progress.

use base64::Engine as _;
use gpui_kit::{div, AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window};

use crate::ui::theme::M3Palette;
use crate::ui::{Message, ZaloApp};


/// Decodes a `data:image/png;base64,...` (or raw base64) QR data URL into image bytes.
pub fn decode_qr_data_url(data_url: &str) -> Option<Vec<u8>> {
    let b64 = match data_url.split_once(",") {
        Some((_, rest)) => rest.trim(),
        None => data_url.trim(),
    };
    if b64.is_empty() {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}

/// The QR login screen.
pub fn view_login(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let _ = (app, p, window, cx, Message::Noop);
    div().size_full().flex().items_center().justify_center().child("Login (porting to GPUI)").into_any_element()
}
