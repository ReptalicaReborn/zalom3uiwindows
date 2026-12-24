//! Dialogs and the app lock screen:
//! - Contacts & Friend Requests (Friends, Received, Sent, Find by phone, New Group, Join Group Link)
//! - Forward picker, Create Poll, History Sync, Saved Messages
//! - Fullscreen media lightbox
//! - Mute duration picker, Delete conversation confirmation
//! - Schedule Send & Set Reminder
//! - App Lock PIN screen

use std::time::Duration;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, img, px, Animation, AnimationExt as _, AnyElement, Context, Div, ElementId, ImageSource,
    InteractiveElement as _, IntoElement, StatefulInteractiveElement as _, ObjectFit, ParentElement as _, SharedString,
    SpringAnimation, Styled as _, StyledImage as _, Window,
};

use crate::ui::icons::{
    svg_icon, svg_icon_rotated, ICON_CHECK, ICON_CHEVRON_RIGHT, ICON_CLOSE, ICON_COPY,
    ICON_FINGERPRINT, ICON_LOCK, ICON_PHOTO, ICON_SYNC,
};
use crate::ui::motion::{self, Enter};
use crate::ui::theme::{Color, M3Palette};
use crate::ui::typography as ty;
use crate::ui::widgets::{
    self, avatar, button, button_with_icon, col, dialog, divider, icon_button, pressable, row,
    scroll_area, ButtonKind,
};
use crate::ui::{ActiveModal, ContactsTab, HelloPurpose, InputOptions, Message, ZaloApp};
use crate::utils::{format_when, now_ms};

fn sid(s: impl Into<String>) -> SharedString {
    SharedString::from(s.into())
}

// ============================================================================
// Shared pieces
// ============================================================================

/// Dialog body: 24px padding, 16px between sections.
fn dialog_body() -> Div {
    col().w_full().p(px(24.0)).gap(px(16.0))
}

fn headline(title: impl Into<SharedString>, p: &M3Palette) -> Div {
    ty::headline_small(title).text_color(p.on_surface)
}

fn muted(text: impl Into<SharedString>, p: &M3Palette) -> Div {
    ty::body_medium(text).text_color(p.on_surface_variant)
}

/// Right-aligned action row.
fn actions(children: Vec<AnyElement>) -> Div {
    row().w_full().justify_end().gap(px(8.0)).children(children)
}

/// M3 text button: `labelLarge` in `color`, pill state layer.
fn text_button(
    id: impl Into<ElementId>,
    label: &'static str,
    color: Color,
    message: Message,
    app: &ZaloApp,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    pressable(id, color)
        .radius(20.0)
        .motion(app.motion())
        .h(px(40.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .on_click_msg(message, cx)
        .child(ty::label_large(label).text_color(color))
        .into_any_element()
}

/// Small outlined chip button used inside list rows.
fn small_button(
    id: impl Into<ElementId>,
    label: &'static str,
    filled: bool,
    message: Message,
    app: &ZaloApp,
    p: &M3Palette,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let fg = if filled { p.on_primary } else { p.primary };
    let mut b = pressable(id, fg)
        .radius(16.0)
        .pressed_radius(8.0)
        .motion(app.motion())
        .h(px(32.0))
        .px(px(14.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .on_click_msg(message, cx)
        .child(ty::label_medium(label).text_color(fg).font_weight(ty::MEDIUM));
    if filled {
        b = b.surface(p.primary);
    } else {
        b = b.border_1().border_color(p.outline);
    }
    b.into_any_element()
}

/// A filled single-line field bound to app state.
#[allow(clippy::too_many_arguments)]
fn field(
    app: &ZaloApp,
    key: impl Into<SharedString>,
    value: &str,
    placeholder: &'static str,
    on_change: impl Fn(String) -> Message + 'static,
    submit: Option<Message>,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let input = app.text_input(
        key,
        value,
        InputOptions::placeholder(placeholder),
        on_change,
        submit,
        window,
        cx,
    );
    widgets::text_field(&input, None, p).into_any_element()
}

fn empty_note(text: &'static str, p: &M3Palette) -> Div {
    div().py(px(24.0)).w_full().child(muted(text, p).text_center())
}

fn list_card(p: &M3Palette) -> Div {
    row().w_full().px(px(12.0)).py(px(10.0)).gap(px(10.0)).rounded(px(16.0)).bg(p.surface_container)
}

fn check_box(checked: bool, p: &M3Palette) -> Div {
    let b = div().size(px(20.0)).flex_none().rounded(px(6.0)).flex().items_center().justify_center();
    if checked {
        b.bg(p.primary).child(svg_icon(ICON_CHECK, 16.0, p.on_primary))
    } else {
        b.border_2().border_color(p.outline)
    }
}

// ============================================================================
// App lock
// ============================================================================

pub const APP_LOCK_PIN_INPUT_ID: &str = "app-lock-pin";

/// The app lock screen: PIN entry, Windows Hello, or both.
pub fn view_app_lock(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let motion = app.motion();
    let has_pin = !app.settings.app_lock_pin_hash.is_empty();
    let hello = app.hello_usable();
    let subtitle = match (hello, has_pin) {
        (true, true) => "Use Windows Hello or enter your PIN",
        (true, false) => "Use Windows Hello to unlock",
        _ => "Enter your PIN to unlock",
    };
    let hello_button = hello.then(|| {
        let label = if app.hello_in_progress {
            "Waiting for Windows Hello\u{2026}"
        } else {
            "Unlock with Windows Hello"
        };
        // Filled when it's the only way in, tonal next to the PIN's Unlock button.
        let kind = if has_pin { ButtonKind::Tonal } else { ButtonKind::Filled };
        widgets::button_with_icon(
            "app-lock-hello",
            Some(ICON_FINGERPRINT),
            label,
            kind,
            p,
            Message::RunWindowsHello(HelloPurpose::Unlock),
            cx,
        )
        .disabled(app.hello_in_progress)
    });

    let mut card = col()
        .items_center()
        .gap(px(12.0))
        .p(px(32.0))
        .child(
            div()
                .size(px(72.0))
                .rounded(px(24.0))
                .bg(p.primary_container)
                .flex()
                .items_center()
                .justify_center()
                .child(svg_icon(ICON_LOCK, 36.0, p.on_primary_container)),
        )
        .child(ty::headline_small("Zal\u{1ECF} is locked").text_color(p.on_surface))
        .child(muted(subtitle, p));

    if !has_pin {
        if let Some(err) = app.pin_error.as_deref() {
            card = card.child(motion::enter(
                ty::body_small(err.to_string()).text_color(p.error),
                sid(format!("pin-error-{err}")),
                Enter::Fade,
                motion,
            ));
        }
        if let Some(b) = hello_button {
            card = card.child(div().pt(px(4.0)).child(b));
        }
        return lock_backdrop(card, p);
    }

    let input = app.text_input(
        APP_LOCK_PIN_INPUT_ID,
        &app.pin_input,
        InputOptions::placeholder("PIN").masked(),
        Message::PinInputChanged,
        Some(Message::SubmitPinUnlock),
        window,
        cx,
    );
    let cx: &Context<ZaloApp> = cx;

    // One dot per entered digit, popping in on a spring.
    let digits = app.pin_input.chars().count().min(16);
    let mut dots = row().h(px(14.0)).gap(px(8.0)).justify_center();
    for i in 0..digits {
        dots = dots.child(
            div().size(px(14.0)).flex().items_center().justify_center().child(
                div().rounded_full().bg(p.primary).with_spring(
                    sid(format!("pin-dot-{i}")),
                    SpringAnimation::new(motion.fast_spatial()).to(1.0_f32).from(0.0_f32),
                    |el, v: f32| el.size(px(12.0 * v.max(0.0))),
                ),
            ),
        );
    }

    let entry = col()
        .w(px(240.0))
        .gap(px(12.0))
        .items_center()
        .child(widgets::text_field(&input, None, p))
        .child(dots);
    // The row shakes horizontally (damped sine) when an error appears.
    let entry: AnyElement = match app.pin_error.as_deref() {
        Some(err) if !motion.reduced => entry
            .with_animation(
                sid(format!("pin-shake-{err}")),
                Animation::new(Duration::from_millis(420)),
                |el, t| {
                    let x = (t * std::f32::consts::TAU * 4.0).sin() * (1.0 - t) * 12.0;
                    el.relative().left(px(x))
                },
            )
            .into_any_element(),
        _ => entry.into_any_element(),
    };

    card = card.child(entry);
    if let Some(err) = app.pin_error.as_deref() {
        card = card.child(motion::enter(
            ty::body_small(err.to_string()).text_color(p.error),
            sid(format!("pin-error-{err}")),
            Enter::Fade,
            motion,
        ));
    }
    let mut buttons = row().gap(px(8.0)).justify_center();
    if let Some(b) = hello_button {
        buttons = buttons.child(b);
    }
    buttons = buttons.child(button("app-lock-submit", "Unlock", ButtonKind::Filled, p, Message::SubmitPinUnlock, cx));
    card = card.child(buttons);

    lock_backdrop(card, p)
}

/// Covers a new window until the daemon has said whether the app is locked.
pub fn view_lock_unsettled(p: &M3Palette) -> AnyElement {
    div()
        .id("lock-unsettled")
        .occlude()
        .size_full()
        .bg(p.background)
        .flex()
        .items_center()
        .justify_center()
        .child(widgets::loading_indicator("lock-unsettled-indicator", 64.0, p))
        .into_any_element()
}

/// The lock card, centred on the window's background.
fn lock_backdrop(card: Div, p: &M3Palette) -> AnyElement {
    div()
        .id("lock-backdrop")
        .occlude()
        .size_full()
        .bg(p.background)
        .flex()
        .items_center()
        .justify_center()
        .child(widgets::elevated_card(p, 28.0).child(card))
        .into_any_element()
}

// ============================================================================
// Dialog layer
// ============================================================================

/// The text field that a dialog is typed into first.
pub fn first_field(modal: &ActiveModal) -> Option<&'static str> {
    match modal {
        ActiveModal::Contacts { tab: ContactsTab::FindPhone } => Some("contacts-phone"),
        ActiveModal::Contacts { tab: ContactsTab::NewGroup } => Some("contacts-group-name"),
        ActiveModal::Contacts { tab: ContactsTab::JoinLink } => Some("contacts-join-link"),
        ActiveModal::CreatePoll => Some("poll-question"),
        ActiveModal::HiddenChatPin(_) => Some("hidden-chat-pin"),
        ActiveModal::ScheduleSend => Some("schedule-delay"),
        ActiveModal::SetReminder { .. } => Some("reminder-delay"),
        _ => None,
    }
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
    let (content, max_w): (AnyElement, f32) = match modal {
        ActiveModal::Contacts { tab } => (contacts(app, *tab, p, window, cx), 620.0),
        ActiveModal::Forward { msg_ids } => (forward(app, msg_ids.len(), p, cx), 440.0),
        ActiveModal::CreatePoll => (create_poll(app, p, window, cx), 460.0),
        ActiveModal::HistorySync => (history_sync(app, p, cx), 520.0),
        ActiveModal::SavedMessages => (saved_messages(app, p, cx), 540.0),
        ActiveModal::Lightbox { url, title } => return lightbox(app, url, title, p, progress, cx),
        ActiveModal::MuteThread(tref) => (mute(app, tref, p, cx), 360.0),
        ActiveModal::RemoveMember { name, .. } => (
            dialog_body()
                .child(headline("Remove group member?", p))
                .child(muted(format!("Remove {name} from this group?"), p))
                .child(actions(vec![
                    text_button("member-cancel", "Cancel", p.primary, Message::CloseModal, app, cx),
                    text_button("member-remove", "Remove", p.error, Message::ConfirmRemoveMember, app, cx),
                ]))
                .into_any_element(),
            400.0,
        ),
        ActiveModal::DeleteThread(tref) => (delete(app, tref, p, cx), 400.0),
        ActiveModal::HiddenChatPin(_) => (hidden_chat_pin(app, p, window, cx), 360.0),
        ActiveModal::ScheduleSend => (schedule(app, p, window, cx), 420.0),
        ActiveModal::SetReminder {
            thread_key,
            thread_name,
            text,
        } => (reminder(app, thread_key, thread_name, text, p, window, cx), 420.0),
        ActiveModal::AddGroupMembers {
            group_id,
            group_name,
        } => (add_group_members(app, group_id, group_name, p, cx), 440.0),
    };
    dialog(content, max_w, p, progress, Message::CloseModal, cx)
}

// ============================================================================
// Contacts
// ============================================================================

const CONTACT_TABS: [(ContactsTab, &str); 6] = [
    (ContactsTab::Friends, "Friends"),
    (ContactsTab::Received, "Requests"),
    (ContactsTab::Sent, "Sent"),
    (ContactsTab::FindPhone, "Find"),
    (ContactsTab::NewGroup, "New Group"),
    (ContactsTab::JoinLink, "Join Link"),
];

fn contacts(
    app: &ZaloApp,
    tab: ContactsTab,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let motion = app.motion();
    let hide = app.settings.hide_avatars;
    let selected_idx = CONTACT_TABS.iter().position(|(t, _)| *t == tab).unwrap_or(0);
    let body_height = (f32::from(window.viewport_size().height) - 272.0).clamp(180.0, 340.0);
    // Keep people and group actions on separate rows when space is tight.
    let compact = f32::from(window.viewport_size().width) < 660.0;
    let columns = if compact { 3 } else { 6 };
    let mut tabs = col().w_full().flex_none().gap(px(4.0));
    for chunk in CONTACT_TABS.chunks(columns) {
        let mut line = row().w_full().gap(px(4.0));
        for &(t, label) in chunk {
            let selected = t == tab;
            let text = match t {
                ContactsTab::Received if !app.friend_requests.is_empty() =>
                    format!("Requests · {}", app.friend_requests.len()),
                ContactsTab::NewGroup => "New group".to_string(),
                ContactsTab::FindPhone => "Find friend".to_string(),
                ContactsTab::JoinLink => "Join group".to_string(),
                _ => label.to_string(),
            };
            let fg = if selected { p.on_primary_container } else { p.on_surface_variant };
            let mut item = pressable(sid(format!("contacts-tab-{label}")), fg)
                .radius(12.0).motion(motion)
                .flex_1().min_w(px(0.0)).h(px(38.0))
                .flex().items_center().justify_center()
                .on_click_msg(Message::OpenContacts(t), &*cx);
            if selected {
                item = item.surface(p.primary_container);
            }
            line = line.child(item.child(
                ty::label_medium(text).text_color(fg)
                    .font_weight(if selected { ty::BOLD } else { ty::MEDIUM })
                    .max_w_full().truncate(),
            ));
        }
        tabs = tabs.child(line);
    }

    let body: AnyElement = match tab {
        ContactsTab::Friends => {
            let mut list = scroll_area("contacts-friends").h(px(body_height)).gap(px(2.0));
            for f in &app.friends {
                list = list.child(
                    pressable(sid(format!("friend-{}", f.id)), p.on_surface)
                        .radius(16.0)
                        .motion(motion)
                        .w_full()
                        .flex_none()
                        .px(px(12.0))
                        .py(px(8.0))
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .on_click_msg(
                            Message::OpenUserThread {
                                user_id: f.id.clone(),
                                name: f.name.clone(),
                            },
                            &*cx,
                        )
                        .child(avatar(&f.name, app.avatar_image(&f.avatar), &format!("user:{}", f.id), false, 40.0, hide, p))
                        .child(
                            ty::body_large(f.name.clone())
                                .text_color(p.on_surface)
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate(),
                        )
                        .child(ty::label_large("Chat").text_color(p.primary)),
                );
            }
            if app.friends.is_empty() {
                list = list.child(empty_note("No friends loaded yet.", p));
            }
            list.into_any_element()
        }
        ContactsTab::Received => {
            let mut list = scroll_area("contacts-received").h(px(body_height)).gap(px(8.0));
            for req in &app.friend_requests {
                list = list.child(
                    list_card(p)
                        .flex_none()
                        .child(avatar(&req.name, app.avatar_image(&req.avatar), &format!("user:{}", req.id), false, 40.0, hide, p))
                        .child(
                            col()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(ty::body_large(req.name.clone()).text_color(p.on_surface).truncate())
                                .child(ty::body_small(req.message.clone()).text_color(p.on_surface_variant).truncate()),
                        )
                        .child(small_button(
                            sid(format!("accept-{}", req.id)),
                            "Accept",
                            true,
                            Message::AcceptFriendRequest(req.id.clone()),
                            app,
                            p,
                            &*cx,
                        ))
                        .child(small_button(
                            sid(format!("reject-{}", req.id)),
                            "Reject",
                            false,
                            Message::RejectFriendRequest(req.id.clone()),
                            app,
                            p,
                            &*cx,
                        )),
                );
            }
            if app.friend_requests.is_empty() {
                list = list.child(empty_note("No pending friend requests.", p));
            }
            list.into_any_element()
        }
        ContactsTab::Sent => {
            let mut list = scroll_area("contacts-sent").h(px(body_height)).gap(px(8.0));
            for req in &app.sent_requests {
                list = list.child(
                    list_card(p)
                        .flex_none()
                        .child(avatar(&req.name, app.avatar_image(&req.avatar), &format!("user:{}", req.id), false, 40.0, hide, p))
                        .child(ty::body_large(req.name.clone()).text_color(p.on_surface).flex_1().min_w(px(0.0)).truncate())
                        .child(small_button(
                            sid(format!("cancel-{}", req.id)),
                            "Cancel",
                            false,
                            Message::CancelSentFriendRequest(req.id.clone()),
                            app,
                            p,
                            &*cx,
                        )),
                );
            }
            if app.sent_requests.is_empty() {
                list = list.child(empty_note("No sent friend requests.", p));
            }
            list.into_any_element()
        }
        ContactsTab::FindPhone => {
            let input = field(
                app,
                "contacts-phone",
                &app.phone_query,
                "Phone number (e.g. 0901234567)",
                Message::PhoneQueryChanged,
                Some(Message::FindUserByPhone),
                p,
                window,
                cx,
            );
            let mut c = col().w_full().gap(px(12.0)).child(
                row()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w(px(0.0)).child(input))
                    .child(button("contacts-search", "Search", ButtonKind::Filled, p, Message::FindUserByPhone, &*cx)),
            );
            if let Some(u) = &app.found_user {
                let status = if u.is_friend {
                    "Already friends"
                } else if u.requested {
                    "Request sent"
                } else {
                    "Found on Zalo"
                };
                let mut card = row()
                    .w_full()
                    .p(px(14.0))
                    .gap(px(12.0))
                    .rounded(px(20.0))
                    .bg(p.surface_container)
                    .child(avatar(&u.name, app.avatar_image(&u.avatar), &format!("user:{}", u.id), false, 48.0, hide, p))
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(ty::title_medium(u.name.clone()).text_color(p.on_surface).truncate())
                            .child(ty::body_small(status).text_color(p.on_surface_variant)),
                    )
                    .child(button(
                        "found-chat",
                        "Chat",
                        ButtonKind::Tonal,
                        p,
                        Message::OpenUserThread {
                            user_id: u.id.clone(),
                            name: u.name.clone(),
                        },
                        &*cx,
                    ));
                if !u.is_friend && !u.requested {
                    card = card.child(button(
                        "found-add",
                        "Add friend",
                        ButtonKind::Filled,
                        p,
                        Message::SendFriendRequest(u.id.clone()),
                        &*cx,
                    ));
                }
                c = c.child(motion::enter(card, sid(format!("found-user-{}", u.id)), Enter::Rise(16.0), motion));
            }
            c.into_any_element()
        }
        ContactsTab::NewGroup => {
            let name = field(
                app,
                "contacts-group-name",
                &app.new_group_name,
                "Group name",
                Message::NewGroupNameChanged,
                None,
                p,
                window,
                cx,
            );
            let mut list = scroll_area("contacts-members").flex_1().min_h(px(0.0)).gap(px(2.0));
            for f in &app.friends {
                let checked = app.new_group_members.contains(&f.id);
                list = list.child(
                    pressable(sid(format!("member-{}", f.id)), p.on_surface)
                        .radius(14.0)
                        .motion(motion)
                        .selected(checked)
                        .w_full()
                        .flex_none()
                        .px(px(10.0))
                        .py(px(7.0))
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .on_click_msg(Message::ToggleNewGroupMember(f.id.clone()), &*cx)
                        .child(check_box(checked, p))
                        .child(avatar(&f.name, app.avatar_image(&f.avatar), &format!("user:{}", f.id), false, 32.0, hide, p))
                        .child(ty::body_medium(f.name.clone()).text_color(p.on_surface).flex_1().min_w(px(0.0)).truncate()),
                );
            }
            col()
                .h(px(body_height))
                .gap(px(10.0))
                .child(name)
                .child(list)
                .child(
                    row()
                        .gap(px(8.0))
                        .child(muted(format!("{} members selected", app.new_group_members.len()), p).flex_1())
                        .child(button("contacts-create-group", "Create group", ButtonKind::Filled, p, Message::CreateGroup, &*cx)),
                )
                .into_any_element()
        }
        ContactsTab::JoinLink => {
            let input = field(
                app,
                "contacts-join-link",
                &app.join_link_input,
                "https://zalo.me/g/...",
                Message::JoinLinkInputChanged,
                Some(Message::JoinGroupByLink),
                p,
                window,
                cx,
            );
            let btn_label = if app.join_link_busy {
                "Joining\u{2026}"
            } else {
                "Join group"
            };
            let mut body_col = col()
                .w_full()
                .gap(px(12.0))
                .child(muted(
                    "Paste a Zalo group invite link (https://zalo.me/g/\u{2026})",
                    p,
                ))
                .child(input);
            if let Some(err) = &app.join_link_error {
                body_col = body_col.child(
                    div()
                        .w_full()
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(12.0))
                        .bg(p.error_container)
                        .child(ty::body_small(err.clone()).text_color(p.on_error_container)),
                );
            }
            body_col
                .child(actions(vec![button(
                    "contacts-join",
                    btn_label,
                    ButtonKind::Filled,
                    p,
                    Message::JoinGroupByLink,
                    &*cx,
                )
                .disabled(app.join_link_busy || app.join_link_input.trim().is_empty())
                .into_any_element()]))
                .into_any_element()
        }
    };

    // Switching tab crossfades the content.
    let body = motion::enter(
        div().w_full().child(body),
        sid(format!("contacts-body-{selected_idx}")),
        Enter::Fade,
        motion,
    );

    dialog_body()
        .child(
            row()
                .w_full()
                .gap(px(8.0))
                .child(headline("Contacts & Groups", p).flex_1().min_w(px(0.0)))
                .child(icon_button("contacts-close", ICON_CLOSE, p.on_surface_variant, p, Message::CloseModal, &*cx)),
        )
        .child(tabs)
        .child(body)
        .into_any_element()
}

// ============================================================================
// Forward
// ============================================================================

fn forward(app: &ZaloApp, count: usize, p: &M3Palette, cx: &Context<ZaloApp>) -> AnyElement {
    let motion = app.motion();
    let mut list = scroll_area("forward-list").h(px(320.0)).gap(px(2.0));
    for t in &app.threads {
        let key = t.key();
        let selected = app.forward_targets.contains(&key);
        list = list.child(
            pressable(sid(format!("fwd-{key}")), p.on_surface)
                .radius(16.0)
                .motion(motion)
                .selected(selected)
                .w_full()
                .flex_none()
                .px(px(10.0))
                .py(px(7.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .on_click_msg(Message::ToggleForwardTarget(key.clone()), cx)
                .child(check_box(selected, p))
                .child(avatar(&t.name, app.avatar_image(&t.avatar), &key, t.kind == "group", 36.0, app.settings.hide_avatars, p))
                .child(ty::body_large(t.name.clone()).text_color(p.on_surface).flex_1().min_w(px(0.0)).truncate()),
        );
    }
    dialog_body()
        .child(headline("Forward message", p))
        .child(muted(format!("Forwarding {count} message(s)"), p))
        .child(list)
        .child(actions(vec![
            button("fwd-cancel", "Cancel", ButtonKind::Text, p, Message::CloseModal, cx).into_any_element(),
            button(
                "fwd-send",
                format!("Send ({})", app.forward_targets.len()),
                ButtonKind::Filled,
                p,
                Message::ConfirmForward,
                cx,
            )
            // Nothing to send to until a chat is picked.
            .disabled(app.forward_targets.is_empty())
            .into_any_element(),
        ]))
        .into_any_element()
}

// ============================================================================
// Hidden chats
// ============================================================================

/// Asks for the PIN that the hidden chats have in Zalo, before one of them opens.
fn hidden_chat_pin(app: &ZaloApp, p: &M3Palette, window: &mut Window, cx: &mut Context<ZaloApp>) -> AnyElement {
    let input = app.text_input(
        "hidden-chat-pin",
        &app.hidden_pin_input,
        InputOptions::placeholder("PIN").masked(),
        Message::HiddenPinInputChanged,
        Some(Message::SubmitHiddenChatPin),
        window,
        cx,
    );
    let error = app.hidden_pin_error.as_deref();
    dialog_body()
        .child(headline("Hidden chat", p))
        .child(muted("You hid this chat in Zalo. Enter the PIN of your hidden chats to open it.", p))
        .child(widgets::text_field(&input, None, p))
        .children(error.map(|err| ty::body_small(err.to_string()).text_color(p.error)))
        .child(actions(vec![
            button("hidden-pin-cancel", "Cancel", ButtonKind::Text, p, Message::CloseModal, cx).into_any_element(),
            button("hidden-pin-ok", "Open", ButtonKind::Filled, p, Message::SubmitHiddenChatPin, cx).into_any_element(),
        ]))
        .into_any_element()
}

// ============================================================================
// Create poll
// ============================================================================

fn switch_row(
    id: &'static str,
    label: &'static str,
    on: bool,
    message: Message,
    app: &ZaloApp,
    p: &M3Palette,
    cx: &Context<ZaloApp>,
) -> Div {
    row()
        .w_full()
        .gap(px(12.0))
        .child(ty::body_large(label).text_color(p.on_surface).flex_1())
        .child(widgets::m3_switch(id, on, p, app.motion(), message, cx))
}

fn create_poll(app: &ZaloApp, p: &M3Palette, window: &mut Window, cx: &mut Context<ZaloApp>) -> AnyElement {
    let motion = app.motion();
    let question = field(
        app,
        "poll-question",
        &app.poll_question_input,
        "Ask a question",
        Message::PollQuestionChanged,
        None,
        p,
        window,
        cx,
    );
    let mut opts = col().w_full().gap(px(8.0));
    for (idx, opt) in app.poll_options_input.iter().enumerate() {
        let placeholder: &'static str = match idx {
            0 => "Option 1",
            1 => "Option 2",
            2 => "Option 3",
            3 => "Option 4",
            4 => "Option 5",
            5 => "Option 6",
            _ => "Option",
        };
        let input = field(
            app,
            format!("poll-option-{idx}"),
            opt,
            placeholder,
            move |v| Message::PollOptionInputChanged { index: idx, text: v },
            None,
            p,
            window,
            cx,
        );
        // Rows added after the dialog opened rise in.
        opts = opts.child(if idx >= 2 {
            motion::enter(div().w_full().child(input), sid(format!("poll-opt-row-{idx}")), Enter::Rise(14.0), motion)
                .into_any_element()
        } else {
            input
        });
    }
    let cx: &Context<ZaloApp> = cx;
    dialog_body()
        .gap(px(12.0))
        .child(headline("Create group poll", p))
        .child(question)
        .child(
            scroll_area("poll-options").max_h(px(260.0)).child(opts),
        )
        .child(
            row().w_full().child(
                button("poll-add-option", "Add another option", ButtonKind::Tonal, p, Message::AddPollDraftOption, cx),
            ),
        )
        .child(switch_row("poll-multi", "Allow multiple choices", app.poll_allow_multiple, Message::SetPollAllowMultiple(!app.poll_allow_multiple), app, p, cx))
        .child(switch_row("poll-add", "Members can add options", app.poll_allow_add, Message::SetPollAllowAdd(!app.poll_allow_add), app, p, cx))
        .child(switch_row("poll-anon", "Anonymous voting", app.poll_anonymous, Message::SetPollAnonymous(!app.poll_anonymous), app, p, cx))
        .child(switch_row("poll-hide-votes", "Hide results until voted", app.poll_hide_vote_preview, Message::SetPollHideVotePreview(!app.poll_hide_vote_preview), app, p, cx))
        .child(
            col()
                .w_full()
                .gap(px(6.0))
                .child(ty::label_medium("Deadline").text_color(p.on_surface_variant))
                .child({
                    let mut chips = row().w_full().flex_wrap().gap(px(6.0));
                    for (lbl, hrs) in [
                        ("None", None),
                        ("1h", Some(1u64)),
                        ("6h", Some(6)),
                        ("24h", Some(24)),
                        ("7d", Some(168)),
                    ] {
                        chips = chips.child(widgets::pill_chip(
                            sid(format!("poll-exp-{lbl}")),
                            lbl,
                            app.poll_expiry_hours == hrs,
                            p,
                            Message::SetPollExpiryHours(hrs),
                            cx,
                        ));
                    }
                    chips
                }),
        )
        .child(actions(vec![
            button("poll-cancel", "Cancel", ButtonKind::Text, p, Message::CloseModal, cx).into_any_element(),
            button("poll-create", "Create poll", ButtonKind::Filled, p, Message::SubmitCreatePoll, cx).into_any_element(),
        ]))
        .into_any_element()
}

// ============================================================================
// Add members to group
// ============================================================================

fn add_group_members(
    app: &ZaloApp,
    group_id: &str,
    group_name: &str,
    p: &M3Palette,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let motion = app.motion();
    let existing: std::collections::HashSet<&str> = app
        .thread_info
        .get(&format!("group:{group_id}"))
        .map(|info| info.members.iter().map(|m| m.id.as_str()).collect())
        .unwrap_or_default();
    let mut list = scroll_area("add-members-list").h(px(320.0)).gap(px(2.0));
    let mut any = false;
    for f in &app.friends {
        if existing.contains(f.id.as_str()) {
            continue;
        }
        any = true;
        let selected = app.add_group_member_targets.contains(&f.id);
        list = list.child(
            pressable(sid(format!("add-gm-{}", f.id)), p.on_surface)
                .radius(16.0)
                .motion(motion)
                .selected(selected)
                .w_full()
                .flex_none()
                .px(px(10.0))
                .py(px(7.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .on_click_msg(Message::ToggleAddGroupMember(f.id.clone()), cx)
                .child(check_box(selected, p))
                .child(avatar(
                    &f.name,
                    app.avatar_image(&f.avatar),
                    &f.id,
                    false,
                    36.0,
                    app.settings.hide_avatars,
                    p,
                ))
                .child(
                    ty::body_large(f.name.clone())
                        .text_color(p.on_surface)
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate(),
                ),
        );
    }
    if !any {
        list = list.child(empty_note("All friends are already in this group", p));
    }
    dialog_body()
        .child(headline(format!("Add members to {group_name}"), p))
        .child(muted(
            format!("{} selected", app.add_group_member_targets.len()),
            p,
        ))
        .child(list)
        .child(actions(vec![
            button("add-gm-cancel", "Cancel", ButtonKind::Text, p, Message::CloseModal, cx)
                .into_any_element(),
            button(
                "add-gm-confirm",
                format!("Add ({})", app.add_group_member_targets.len()),
                ButtonKind::Filled,
                p,
                Message::ConfirmAddGroupMembers,
                cx,
            )
            .disabled(app.add_group_member_targets.is_empty())
            .into_any_element(),
        ]))
        .into_any_element()
}

// ============================================================================
// History sync
// ============================================================================

fn history_sync(app: &ZaloApp, p: &M3Palette, cx: &Context<ZaloApp>) -> AnyElement {
    let hs = &app.history_sync;
    let running = hs.is_running();
    let pc = *p;
    let icon: AnyElement = if running && !app.motion().reduced {
        div()
            .with_animation(
                "sync-icon",
                Animation::new(Duration::from_millis(1600)).repeat(),
                move |el, t| el.child(svg_icon_rotated(ICON_SYNC, 22.0, pc.primary, -t)),
            )
            .into_any_element()
    } else {
        svg_icon(ICON_SYNC, 22.0, p.primary).into_any_element()
    };

    // Newest first: what is happening now is in view without scrolling.
    let mut log = scroll_area("sync-log").h(px(180.0)).gap(px(3.0));
    for line in hs.log.iter().rev() {
        log = log.child(ty::body_small(line.clone()).text_color(p.on_surface_variant).flex_none());
    }

    let action = if running {
        button("sync-cancel", "Cancel sync", ButtonKind::Danger, p, Message::CancelHistorySync, cx)
    } else {
        button("sync-start", "Start sync", ButtonKind::Filled, p, Message::StartHistorySync, cx)
    };

    dialog_body()
        .child(
            row()
                .w_full()
                .gap(px(8.0))
                .child(headline("Sync message history from phone", p).flex_1().min_w(px(0.0)))
                .child(icon_button("sync-close", ICON_CLOSE, p.on_surface_variant, p, Message::CloseModal, cx)),
        )
        .child(
            row()
                .w_full()
                .gap(px(10.0))
                .child(icon)
                .child(ty::body_medium(hs.title()).text_color(p.on_surface).flex_1().min_w(px(0.0)))
                .when(running, |el| {
                    el.child(ty::body_medium(format!("{}%", hs.progress.min(100))).text_color(p.on_surface_variant))
                }),
        )
        .child(widgets::wavy_progress("sync-wave", hs.fraction(), p))
        .child(ty::body_small(hs.summary()).text_color(if hs.is_failed() { p.error } else { p.on_surface_variant }))
        .child(div().w_full().p(px(10.0)).rounded(px(14.0)).bg(p.surface_container).child(log))
        .child(actions(vec![action.into_any_element()]))
        .into_any_element()
}

// ============================================================================
// Saved messages
// ============================================================================

fn saved_messages(app: &ZaloApp, p: &M3Palette, cx: &Context<ZaloApp>) -> AnyElement {
    let mut list = scroll_area("saved-list").h(px(360.0)).gap(px(8.0));
    let mut none = true;
    for sm in app.settings.saved_messages.iter().filter(|sm| !app.out_of_sight(&sm.thread_key)) {
        none = false;
        list = list.child(
            col()
                .w_full()
                .flex_none()
                .px(px(14.0))
                .py(px(10.0))
                .gap(px(4.0))
                .rounded(px(16.0))
                .bg(p.surface_container)
                .child(
                    row()
                        .gap(px(8.0))
                        .child(
                            ty::label_medium(format!("{} \u{B7} {}", sm.thread_name, sm.from_name))
                                .text_color(p.primary)
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate(),
                        )
                        .child(ty::label_small(format_when(sm.ts, now_ms())).text_color(p.on_surface_variant))
                        .child(small_button(
                            sid(format!("saved-rm-{}", sm.id)),
                            "Remove",
                            false,
                            Message::RemoveSavedMessage(sm.id.clone()),
                            app,
                            p,
                            cx,
                        )),
                )
                .child(ty::body_medium(sm.text.clone()).text_color(p.on_surface)),
        );
    }
    if none {
        list = list.child(empty_note("No bookmarked messages yet. Click any message and tap Save.", p));
    }
    dialog_body()
        .child(
            row()
                .child(headline("Saved messages", p).flex_1())
                .child(icon_button("saved-close", ICON_CLOSE, p.on_surface_variant, p, Message::CloseModal, cx)),
        )
        .child(list)
        .into_any_element()
}

// ============================================================================
// Lightbox
// ============================================================================

fn lightbox(
    app: &ZaloApp,
    url: &str,
    title: &str,
    p: &M3Palette,
    progress: f32,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let t = progress.clamp(0.0, 1.0);
    let white = Color::from_rgba(1.0, 1.0, 1.0, 1.0);
    let zoom = app.lightbox_zoom.clamp(1.0, 3.0);
    let zoom_pct = (zoom * 100.0).round() as i32;
    let can_zoom_out = zoom > 1.01;
    let can_zoom_in = zoom < 2.99;

    let gallery_len = app.lightbox_gallery.len();
    let has_gallery = gallery_len > 1;
    let current_index = if has_gallery {
        app.lightbox_index.min(gallery_len - 1)
    } else {
        0
    };
    let has_prev = has_gallery && current_index > 0;
    let has_next = has_gallery && current_index + 1 < gallery_len;

    let picture: AnyElement = match app.image(url) {
        Some(image) => {
            // Compute explicit fitted pixel dimensions instead of `img(...).size_full()`.
            // GPUI's `Img` sets `style.aspect_ratio = Some(w/h)` during layout, which makes Taffy
            // ignore `h: 100%` inside a block parent and overflow vertically (chopping top/bottom
            // of 16:9, 4:3, and 9:16 photos under `stage.overflow_hidden()`).
            let stage_pad = 16.0 + (1.0 - t) * 56.0;
            let avail_w = (app.window_width - stage_pad * 2.0).max(160.0);
            let avail_h = (app.window_height - 32.0 - 64.0 - 72.0 - stage_pad * 2.0).max(120.0);
            let (fit_w, fit_h) = app
                .image_size(url)
                .map(|(sw, sh)| crate::ui::pictures::fit_in_box(sw, sh, avail_w, avail_h))
                .unwrap_or((avail_w, avail_h));
            if zoom > 1.01 {
                let zw = (fit_w * zoom).round();
                let zh = (fit_h * zoom).round();
                div()
                    .id("lightbox-zoom-scroll")
                    .occlude()
                    .size_full()
                    .overflow_scroll()
                    .child(
                        div()
                            .min_w_full()
                            .min_h_full()
                            .w(px(zw.max(avail_w)))
                            .h(px(zh.max(avail_h)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(ImageSource::Render(image))
                                    .w(px(zw))
                                    .h(px(zh))
                                    .flex_none()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("lightbox-photo")
                            .occlude()
                            .flex_none()
                            .child(
                                img(ImageSource::Render(image))
                                    .w(px(fit_w.round()))
                                    .h(px(fit_h.round()))
                                    .flex_none()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .into_any_element()
            }
        }
        // A failed (or unfetchable) picture shows a static error with Retry instead of an endless
        // spinner, which would otherwise redraw every frame until the viewer is closed. It stays
        // while the app tries again by itself.
        None if app.image_failed.contains_key(url)
            || !(url.starts_with("http://") || url.starts_with("https://")) =>
        {
            col()
                .size_full()
                .items_center()
                .justify_center()
                .gap(px(16.0))
                .child(svg_icon(ICON_PHOTO, 48.0, white.alpha(0.6)))
                .child(ty::body_large("Couldn\u{2019}t load image").text_color(white.alpha(0.8)))
                .child(button(
                    "lightbox-retry",
                    "Retry",
                    ButtonKind::Outlined,
                    &lightbox_outline_palette(p),
                    Message::OpenLightbox {
                        url: url.to_string(),
                        title: title.to_string(),
                    },
                    cx,
                ))
                .into_any_element()
        }
        None => col()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(16.0))
            .child(widgets::loading_indicator("lightbox-loading", 56.0, p))
            .child(ty::body_large("Loading image\u{2026}").text_color(white.alpha(0.8)))
            .into_any_element(),
    };

    let zoom_controls = row()
        .flex_none()
        .h(px(36.0))
        .px(px(4.0))
        .rounded_full()
        .bg(white.alpha(0.14))
        .gap(px(2.0))
        .child(
            pressable("lightbox-zoom-out", white)
                .radius(16.0)
                .motion(app.motion())
                .size(px(32.0))
                .flex()
                .items_center()
                .justify_center()
                .disabled(!can_zoom_out)
                .on_click_msg(Message::LightboxZoom(-0.25), cx)
                .child(ty::title_medium("\u{2212}").text_color(white)),
        )
        .child(
            pressable("lightbox-zoom-reset", white)
                .radius(14.0)
                .motion(app.motion())
                .h(px(32.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .on_click_msg(Message::LightboxZoom(0.0), cx)
                .child(
                    ty::label_medium(format!("{zoom_pct}%"))
                        .text_color(white)
                        .font_weight(ty::MEDIUM)
                        .whitespace_nowrap(),
                ),
        )
        .child(
            pressable("lightbox-zoom-in", white)
                .radius(16.0)
                .motion(app.motion())
                .size(px(32.0))
                .flex()
                .items_center()
                .justify_center()
                .disabled(!can_zoom_in)
                .on_click_msg(Message::LightboxZoom(0.25), cx)
                .child(ty::title_medium("+").text_color(white)),
        );

    let mut top = row()
        .id("lightbox-top")
        .occlude()
        .w_full()
        .flex_none()
        .h(px(64.0))
        .px(px(12.0))
        .gap(px(8.0))
        .child(icon_button("lightbox-close", ICON_CLOSE, white, p, Message::CloseModal, cx))
        .child(
            ty::title_medium(title.to_string())
                .text_color(white)
                .flex_1()
                .min_w(px(0.0))
                .truncate(),
        );
    if has_gallery {
        top = top.child(
            div()
                .h(px(30.0))
                .px(px(12.0))
                .rounded_full()
                .bg(white.alpha(0.14))
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .child(
                    ty::label_medium(format!("{} / {}", current_index + 1, gallery_len))
                        .text_color(white)
                        .font_weight(ty::MEDIUM)
                        .whitespace_nowrap(),
                ),
        );
    }
    top = top.child(zoom_controls);

    let mut stage = div()
        .relative()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .w_full()
        .overflow_hidden()
        .child(
            div()
                .size_full()
                .p(px(16.0 + (1.0 - t) * 56.0))
                .child(picture),
        );
    if has_prev {
        stage = stage.child(
            div()
                .absolute()
                .left(px(16.0))
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .child(
                    div().id("lightbox-prev-wrap").occlude().child(
                        pressable("lightbox-prev", white)
                            .surface(Color::from_rgba(0.0, 0.0, 0.0, 0.52))
                            .border_1()
                            .border_color(white.alpha(0.24))
                            .radius(24.0)
                            .pressed_radius(16.0)
                            .motion(app.motion())
                            .size(px(48.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click_msg(Message::LightboxStep(-1), cx)
                            .child(svg_icon_rotated(ICON_CHEVRON_RIGHT, 28.0, white, 0.5)),
                    ),
                ),
        );
    }
    if has_next {
        stage = stage.child(
            div()
                .absolute()
                .right(px(16.0))
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .child(
                    div().id("lightbox-next-wrap").occlude().child(
                        pressable("lightbox-next", white)
                            .surface(Color::from_rgba(0.0, 0.0, 0.0, 0.52))
                            .border_1()
                            .border_color(white.alpha(0.24))
                            .radius(24.0)
                            .pressed_radius(16.0)
                            .motion(app.motion())
                            .size(px(48.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click_msg(Message::LightboxStep(1), cx)
                            .child(svg_icon(ICON_CHEVRON_RIGHT, 28.0, white)),
                    ),
                ),
        );
    }

    let bottom = row()
        .id("lightbox-bottom")
        .occlude()
        .w_full()
        .flex_none()
        .h(px(72.0))
        .justify_center()
        .gap(px(12.0))
        .child(button_with_icon(
            "lightbox-copy",
            Some(ICON_COPY),
            "Copy image",
            ButtonKind::Tonal,
            p,
            Message::CopyImageToClipboard(url.to_string()),
            cx,
        ))
        .child(button(
            "lightbox-save",
            "Save to disk",
            ButtonKind::Tonal,
            p,
            Message::SaveMediaToDisk {
                url: url.to_string(),
                suggested_name: title.to_string(),
            },
            cx,
        ))
        .child(button(
            "lightbox-open",
            "Open externally",
            ButtonKind::Outlined,
            &lightbox_outline_palette(p),
            Message::OpenAttachment {
                url: url.to_string(),
                name: title.to_string(),
                ext: None,
            },
            cx,
        ));

    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("lightbox-scrim")
                .occlude()
                .absolute()
                .inset_0()
                // Solid black once open, like Android's `PhotoViewer`.
                .bg(Color::from_rgba(0.0, 0.0, 0.0, t))
                .on_click(ZaloApp::on_click(Message::CloseModal, cx)),
        )
        .child(
            col()
                .absolute()
                .inset_0()
                .opacity(t)
                .child(top)
                // The picture fades in and grows into place: the padding shrinks as it enters.
                .child(stage)
                .child(bottom),
        )
        .into_any_element()
}

/// The outlined "Open externally" button sits on the dark scrim, so it uses light content colors.
fn lightbox_outline_palette(p: &M3Palette) -> M3Palette {
    let mut q = *p;
    q.primary = Color::from_rgba(1.0, 1.0, 1.0, 0.92);
    q.outline = Color::from_rgba(1.0, 1.0, 1.0, 0.5);
    q
}

// ============================================================================
// Mute / Delete
// ============================================================================

fn mute(app: &ZaloApp, tref: &crate::models::ThreadRef, p: &M3Palette, cx: &Context<ZaloApp>) -> AnyElement {
    let mut c = col().w_full().p(px(24.0)).gap(px(4.0)).child(headline("Mute notifications", p));
    c = c.child(div().h(px(8.0)));
    for (label, duration) in crate::models::MUTE_OPTIONS {
        c = c.child(
            pressable(sid(format!("mute-{}", duration.unwrap_or("off"))), p.on_surface)
                .radius(16.0)
                .motion(app.motion())
                .w_full()
                .h(px(48.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .on_click_msg(
                    Message::MuteThread {
                        tref: tref.clone(),
                        duration,
                    },
                    cx,
                )
                .child(ty::body_large(label).text_color(p.on_surface)),
        );
    }
    c.child(div().h(px(8.0)))
        .child(actions(vec![text_button("mute-cancel", "Cancel", p.primary, Message::CloseModal, app, cx)]))
        .into_any_element()
}

fn delete(app: &ZaloApp, tref: &crate::models::ThreadRef, p: &M3Palette, cx: &Context<ZaloApp>) -> AnyElement {
    dialog_body()
        .child(headline("Delete conversation?", p))
        .child(muted("The chat history is deleted for you. Others in the chat still see it.", p))
        .child(actions(vec![
            text_button("delete-cancel", "Cancel", p.primary, Message::CloseModal, app, cx),
            text_button("delete-confirm", "Delete", p.error, Message::ConfirmDeleteThread(tref.clone()), app, cx),
        ]))
        .into_any_element()
}

// ============================================================================
// Schedule / Reminder
// ============================================================================

fn pending_row(
    id: String,
    title: String,
    text: String,
    failed: bool,
    remove: Message,
    p: &M3Palette,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    list_card(p)
        .flex_none()
        .child(
            col()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    ty::label_medium(title)
                        .text_color(if failed { p.error } else { p.primary })
                        .truncate(),
                )
                .child(ty::body_medium(text).text_color(p.on_surface).truncate()),
        )
        .child(icon_button(sid(format!("pending-rm-{id}")), ICON_CLOSE, p.on_surface_variant, p, remove, cx))
        .into_any_element()
}

fn schedule(app: &ZaloApp, p: &M3Palette, window: &mut Window, cx: &mut Context<ZaloApp>) -> AnyElement {
    let motion = app.motion();
    let input = field(
        app,
        "schedule-delay",
        &app.schedule_delay_mins,
        "30",
        Message::ScheduleDelayChanged,
        Some(Message::ConfirmScheduleSend),
        p,
        window,
        cx,
    );
    let cx: &Context<ZaloApp> = cx;
    let mut c = dialog_body()
        .child(headline("Schedule message", p))
        .child(ty::body_medium(format!("Message: {}", app.composer_text)).text_color(p.on_surface).line_clamp(4))
        .child(muted("Send after (minutes from now):", p))
        .child(input);
    let scheduled = app.scheduled_in_sight();
    if !scheduled.is_empty() {
        let mut list = scroll_area("scheduled-list").max_h(px(180.0)).gap(px(8.0));
        for it in scheduled {
            list = list.child(motion::enter(
                div().w_full().child(pending_row(
                    it.id.clone(),
                    format!("{} \u{B7} {}", it.thread_name, it.status()),
                    it.text.clone(),
                    it.failed,
                    Message::RemoveScheduledMessage(it.id.clone()),
                    p,
                    cx,
                )),
                sid(format!("sched-{}", it.id)),
                Enter::Rise(12.0),
                motion,
            ));
        }
        c = c.child(divider(p)).child(ty::title_small("Scheduled").text_color(p.on_surface_variant)).child(list);
    }
    c.child(actions(vec![
        button("schedule-cancel", "Cancel", ButtonKind::Text, p, Message::CloseModal, cx).into_any_element(),
        button("schedule-ok", "Schedule", ButtonKind::Filled, p, Message::ConfirmScheduleSend, cx).into_any_element(),
    ]))
    .into_any_element()
}

fn reminder(
    app: &ZaloApp,
    thread_key: &str,
    thread_name: &str,
    body: &str,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let motion = app.motion();
    let input = field(
        app,
        "reminder-delay",
        &app.reminder_delay_mins,
        "15",
        Message::ReminderDelayChanged,
        Some(Message::ConfirmSetReminder {
            thread_key: thread_key.to_string(),
            thread_name: thread_name.to_string(),
            text: body.to_string(),
        }),
        p,
        window,
        cx,
    );
    let cx: &Context<ZaloApp> = cx;
    let mut c = dialog_body()
        .child(headline("Set reminder", p))
        .child(ty::body_medium(format!("{thread_name}: {body}")).text_color(p.on_surface).line_clamp(4))
        .child(muted("Remind me in (minutes):", p))
        .child(input);
    let reminders = app.reminders_in_sight();
    if !reminders.is_empty() {
        let mut list = scroll_area("reminder-list").max_h(px(180.0)).gap(px(8.0));
        for it in reminders {
            list = list.child(motion::enter(
                div().w_full().child(pending_row(
                    it.id.clone(),
                    format!("{} \u{B7} {}", it.thread_name, format_when(it.remind_at, now_ms())),
                    it.text.clone(),
                    false,
                    Message::RemoveReminder(it.id.clone()),
                    p,
                    cx,
                )),
                sid(format!("rem-{}", it.id)),
                Enter::Rise(12.0),
                motion,
            ));
        }
        c = c.child(divider(p)).child(ty::title_small("Reminders").text_color(p.on_surface_variant)).child(list);
    }
    c.child(actions(vec![
        button("reminder-cancel", "Cancel", ButtonKind::Text, p, Message::CloseModal, cx).into_any_element(),
        button(
            "reminder-ok",
            "Set reminder",
            ButtonKind::Filled,
            p,
            Message::ConfirmSetReminder {
                thread_key: thread_key.to_string(),
                thread_name: thread_name.to_string(),
                text: body.to_string(),
            },
            cx,
        )
        .into_any_element(),
    ]))
    .into_any_element()
}
