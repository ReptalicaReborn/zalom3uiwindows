//! Modal overlays & dialogs:
//! - Contacts & Friend Requests (Friends, Received, Sent, Find by phone, New Group, Join Group Link)
//! - Forward picker (single & multi-select)
//! - Create Poll modal
//! - History Sync from phone modal (Start/Cancel, live wavy progress & log)
//! - Saved Messages viewer
//! - Fullscreen Media Lightbox (save via `rfd`, open externally)
//! - Mute duration picker & Delete conversation confirmation
//! - Schedule Send & Set Reminder dialogs
//! - App Lock PIN screen

use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, image, row, scrollable,
    text_input, toggler,
};
use crate::ui::typography::text;
use iced::{Alignment, Element, Length};

use crate::models::ThreadRef;
use crate::ui::icons::{
    svg_icon, ICON_CLOSE, ICON_LOCK, ICON_SYNC,
};
use crate::ui::theme::{
    card_style, danger_pill_button_style, elevated_card_style, icon_button_style,
    list_row_button_style, m3_scrollable_style, m3_toggler_style, menu_item_button_style,
    outlined_button_style, pill_button_style, pill_input_style, tonal_button_style, M3Palette,
};
use crate::ui::typography as ty;
use crate::ui::widgets::{
    avatar_widget, connected_button_group, m3_modal_backdrop, wavy_progress_bar,
};
use crate::ui::{ActiveModal, ContactsTab, Message, ZaloApp};
use crate::utils::format_clock;

/// Full-window App Lock PIN screen when `app.app_locked == true`.
pub fn view_app_lock<'a>(app: &'a ZaloApp, palette: M3Palette) -> Element<'a, Message> {
    let p = palette;
    let mut col = column![
        container(svg_icon(ICON_LOCK, 36.0, p.on_primary_container))
            .width(Length::Fixed(72.0))
            .height(Length::Fixed(72.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| card_style(p.primary_container, 24.0)),
        text("Zalỏ is locked").size(22).color(p.on_surface),
        text("Enter your PIN to unlock")
            .size(13)
            .color(p.on_surface_variant),
        text_input("PIN", &app.pin_input)
            .on_input(Message::PinInputChanged)
            .on_submit(Message::SubmitPinUnlock)
            .secure(true)
            .padding([12, 16])
            .width(Length::Fixed(240.0))
            .size(16)
            .style(pill_input_style(p, 18.0)),
    ]
    .spacing(12)
    .align_x(Alignment::Center);

    if let Some(err) = &app.pin_error {
        col = col.push(text(err).size(12).color(p.error));
    }

    col = col.push(
        button(text("Unlock").size(14))
            .padding([10, 28])
            .on_press(Message::SubmitPinUnlock)
            .style(pill_button_style(p)),
    );

    container(
        container(col)
            .padding(32)
            .style(move |_| elevated_card_style(&p, 28.0)),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(move |_| card_style(p.background, 0.0))
    .into()
}

pub fn view_active_modal<'a>(
    app: &'a ZaloApp,
    palette: M3Palette,
) -> Option<Element<'a, Message>> {
    let modal = app.active_modal.as_ref()?;
    let p = palette;

    let card: Element<'_, Message> = match modal {
        ActiveModal::Contacts { tab } => view_contacts_modal(app, *tab, p),
        ActiveModal::Forward { msg_ids } => view_forward_modal(app, msg_ids, p),
        ActiveModal::CreatePoll => view_create_poll_modal(app, p),
        ActiveModal::HistorySync => view_history_sync_modal(app, p),
        ActiveModal::SavedMessages => view_saved_messages_modal(app, p),
        ActiveModal::Lightbox { url, title } => view_lightbox_modal(app, url, title, p),
        ActiveModal::MuteThread(tref) => view_mute_modal(tref, p),
        ActiveModal::DeleteThread(tref) => view_delete_modal(tref, p),
        ActiveModal::ScheduleSend => view_schedule_modal(app, p),
        ActiveModal::SetReminder {
            thread_key,
            thread_name,
            text: body,
        } => view_reminder_modal(app, thread_key, thread_name, body, p),
    };

    Some(m3_modal_backdrop(card, Message::CloseModal, p))
}

/// Dialog title (`headlineSmall`, as in M3 `AlertDialog`) with a close button for mouse users.
fn modal_header<'a>(title: &'a str, p: M3Palette) -> Element<'a, Message> {
    row![
        container(ty::headline_small(title).font(ty::ROBOTO).color(p.on_surface)).width(Length::Fill),
        button(svg_icon(ICON_CLOSE, 24.0, p.on_surface_variant))
            .padding(8)
            .on_press(Message::CloseModal)
            .style(icon_button_style(p, None)),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .into()
}

/// M3 `TextButton`: `labelLarge` text in `primary` (or `error`), pill hover.
fn text_button<'a>(label: &'a str, color: iced::Color, msg: Message, p: M3Palette) -> Element<'a, Message> {
    button(ty::label_large(label).color(color))
        .padding([10, 12])
        .on_press(msg)
        .style(menu_item_button_style(p, 999.0))
        .into()
}

fn view_contacts_modal<'a>(
    app: &'a ZaloApp,
    tab: ContactsTab,
    p: M3Palette,
) -> Element<'a, Message> {
    let tabs = connected_button_group(
        vec![
            (
                format!("Friends ({})", app.friends.len()),
                tab == ContactsTab::Friends,
                Message::OpenContacts(ContactsTab::Friends),
            ),
            (
                format!("Requests ({})", app.friend_requests.len()),
                tab == ContactsTab::Received,
                Message::OpenContacts(ContactsTab::Received),
            ),
            (
                "Sent".to_string(),
                tab == ContactsTab::Sent,
                Message::OpenContacts(ContactsTab::Sent),
            ),
            (
                "Find".to_string(),
                tab == ContactsTab::FindPhone,
                Message::OpenContacts(ContactsTab::FindPhone),
            ),
            (
                "New Group".to_string(),
                tab == ContactsTab::NewGroup,
                Message::OpenContacts(ContactsTab::NewGroup),
            ),
            (
                "Join Link".to_string(),
                tab == ContactsTab::JoinLink,
                Message::OpenContacts(ContactsTab::JoinLink),
            ),
        ],
        p,
    );

    let body: Element<'_, Message> = match tab {
        ContactsTab::Friends => {
            let mut col = column![].spacing(4);
            for f in &app.friends {
                let av = app.image_cache.get(&f.avatar).map(Vec::as_slice);
                col = col.push(
                    button(
                        row![
                            avatar_widget(
                                &f.name,
                                av,
                                &format!("user:{}", f.id),
                                false,
                                36.0,
                                app.settings.hide_avatars,
                                &p,
                            ),
                            text(&f.name).size(14).color(p.on_surface),
                            horizontal_space(),
                            text("Chat →").size(12).color(p.primary),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([8, 12])
                    .on_press(Message::OpenUserThread {
                        user_id: f.id.clone(),
                        name: f.name.clone(),
                    })
                    .style(list_row_button_style(p, false, 14.0)),
                );
            }
            if app.friends.is_empty() {
                col = col.push(
                    text("No friends loaded yet.")
                        .size(13)
                        .color(p.on_surface_variant),
                );
            }
            scrollable(col)
                .height(Length::Fixed(340.0))
                .style(m3_scrollable_style(p))
                .into()
        }
        ContactsTab::Received => {
            let mut col = column![].spacing(8);
            for req in &app.friend_requests {
                col = col.push(
                    container(
                        row![
                            avatar_widget(
                                &req.name,
                                None,
                                &format!("user:{}", req.id),
                                false,
                                38.0,
                                app.settings.hide_avatars,
                                &p,
                            ),
                            column![
                                text(&req.name).size(14).color(p.on_surface),
                                text(&req.message).size(12).color(p.on_surface_variant),
                            ]
                            .spacing(2),
                            horizontal_space(),
                            button(text("Accept").size(12))
                                .padding([6, 12])
                                .on_press(Message::AcceptFriendRequest(req.id.clone()))
                                .style(pill_button_style(p)),
                            button(text("Reject").size(12))
                                .padding([6, 12])
                                .on_press(Message::RejectFriendRequest(req.id.clone()))
                                .style(outlined_button_style(p)),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .padding([10, 12])
                    .style(move |_| card_style(p.surface_container, 16.0)),
                );
            }
            if app.friend_requests.is_empty() {
                col = col.push(
                    text("No pending friend requests.")
                        .size(13)
                        .color(p.on_surface_variant),
                );
            }
            scrollable(col)
                .height(Length::Fixed(340.0))
                .style(m3_scrollable_style(p))
                .into()
        }
        ContactsTab::Sent => {
            let mut col = column![].spacing(8);
            for req in &app.sent_requests {
                col = col.push(
                    container(
                        row![
                            avatar_widget(
                                &req.name,
                                None,
                                &format!("user:{}", req.id),
                                false,
                                36.0,
                                app.settings.hide_avatars,
                                &p,
                            ),
                            text(&req.name).size(14).color(p.on_surface),
                            horizontal_space(),
                            button(text("Cancel").size(12))
                                .padding([6, 12])
                                .on_press(Message::CancelSentFriendRequest(req.id.clone()))
                                .style(outlined_button_style(p)),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .padding([10, 12])
                    .style(move |_| card_style(p.surface_container, 16.0)),
                );
            }
            if app.sent_requests.is_empty() {
                col = col.push(
                    text("No sent friend requests.")
                        .size(13)
                        .color(p.on_surface_variant),
                );
            }
            scrollable(col)
                .height(Length::Fixed(340.0))
                .style(m3_scrollable_style(p))
                .into()
        }
        ContactsTab::FindPhone => {
            let mut col = column![
                row![
                    text_input("Phone number (e.g. 0901234567)…", &app.phone_query)
                        .on_input(Message::PhoneQueryChanged)
                        .on_submit(Message::FindUserByPhone)
                        .padding([10, 14])
                        .size(13)
                        .style(pill_input_style(p, 18.0)),
                    button(text("Search").size(13))
                        .padding([10, 18])
                        .on_press(Message::FindUserByPhone)
                        .style(pill_button_style(p)),
                ]
                .spacing(8),
            ]
            .spacing(12);

            if let Some(u) = &app.found_user {
                col = col.push(
                    container(
                        row![
                            avatar_widget(
                                &u.name,
                                None,
                                &format!("user:{}", u.id),
                                false,
                                44.0,
                                app.settings.hide_avatars,
                                &p,
                            ),
                            column![
                                text(&u.name).size(15).color(p.on_surface),
                                text(if u.is_friend {
                                    "Already friends"
                                } else if u.requested {
                                    "Request sent"
                                } else {
                                    "Found on Zalo"
                                })
                                .size(12)
                                .color(p.on_surface_variant),
                            ]
                            .spacing(2),
                            horizontal_space(),
                            button(text("Chat").size(12))
                                .padding([7, 14])
                                .on_press(Message::OpenUserThread {
                                    user_id: u.id.clone(),
                                    name: u.name.clone(),
                                })
                                .style(tonal_button_style(p, true)),
                            if !u.is_friend && !u.requested {
                                Element::from(
                                    button(text("Add friend").size(12))
                                        .padding([7, 14])
                                        .on_press(Message::SendFriendRequest(u.id.clone()))
                                        .style(pill_button_style(p)),
                                )
                            } else {
                                text("").into()
                            }
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .padding(14)
                    .style(move |_| card_style(p.surface_container, 18.0)),
                );
            }
            col.height(Length::Fixed(340.0)).into()
        }
        ContactsTab::NewGroup => {
            let mut mlist = column![].spacing(4);
            for f in &app.friends {
                let checked = app.new_group_members.contains(&f.id);
                mlist = mlist.push(
                    button(
                        row![
                            text(if checked { "☑" } else { "☐" }).size(15).color(p.primary),
                            text(&f.name).size(13).color(p.on_surface),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([7, 10])
                    .on_press(Message::ToggleNewGroupMember(f.id.clone()))
                    .style(list_row_button_style(p, checked, 12.0)),
                );
            }
            column![
                text_input("Group name…", &app.new_group_name)
                    .on_input(Message::NewGroupNameChanged)
                    .padding([10, 14])
                    .size(13)
                    .style(pill_input_style(p, 16.0)),
                scrollable(mlist)
                    .height(Length::Fixed(230.0))
                    .style(m3_scrollable_style(p)),
                row![
                    text(format!("{} members selected", app.new_group_members.len()))
                        .size(12)
                        .color(p.on_surface_variant),
                    horizontal_space(),
                    button(text("Create group").size(13))
                        .padding([9, 20])
                        .on_press(Message::CreateGroup)
                        .style(pill_button_style(p)),
                ]
                .align_y(Alignment::Center),
            ]
            .spacing(10)
            .into()
        }
        ContactsTab::JoinLink => column![
            text("Paste a Zalo group invite link (https://zalo.me/g/…)")
                .size(13)
                .color(p.on_surface_variant),
            text_input("https://zalo.me/g/...", &app.join_link_input)
                .on_input(Message::JoinLinkInputChanged)
                .on_submit(Message::JoinGroupByLink)
                .padding([10, 14])
                .size(13)
                .style(pill_input_style(p, 16.0)),
            row![
                horizontal_space(),
                button(text("Join group").size(13))
                    .padding([9, 20])
                    .on_press(Message::JoinGroupByLink)
                    .style(pill_button_style(p)),
            ],
        ]
        .spacing(12)
        .height(Length::Fixed(220.0))
        .into(),
    };

    container(
        column![modal_header("Contacts & Groups", p), tabs, body]
            .spacing(14)
            .width(Length::Fixed(620.0)),
    )
    .padding(24)
    .style(move |_| elevated_card_style(&p, 28.0))
    .into()
}

fn view_forward_modal<'a>(
    app: &'a ZaloApp,
    msg_ids: &'a [String],
    p: M3Palette,
) -> Element<'a, Message> {
    let mut list = column![].spacing(4);
    for t in &app.threads {
        let key = t.key();
        let selected = app.forward_targets.contains(&key);
        list = list.push(
            button(
                row![
                    text(if selected { "☑" } else { "☐" }).size(15).color(p.primary),
                    avatar_widget(
                        &t.name,
                        app.image_cache.get(&t.avatar).map(Vec::as_slice),
                        &key,
                        t.kind == "group",
                        32.0,
                        app.settings.hide_avatars,
                        &p,
                    ),
                    text(&t.name).size(13).color(p.on_surface),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([7, 10])
            .on_press(Message::ToggleForwardTarget(key))
            .style(list_row_button_style(p, selected, 14.0)),
        );
    }

    container(
        column![
            modal_header("Forward message", p),
            text(format!("Forwarding {} message(s)", msg_ids.len()))
                .size(12)
                .color(p.on_surface_variant),
            scrollable(list)
                .height(Length::Fixed(300.0))
                .style(m3_scrollable_style(p)),
            row![
                horizontal_space(),
                button(text("Cancel").size(13))
                    .padding([8, 16])
                    .on_press(Message::CloseModal)
                    .style(outlined_button_style(p)),
                button(text(format!("Send ({})", app.forward_targets.len())).size(13))
                    .padding([8, 20])
                    .on_press(Message::ConfirmForward)
                    .style(pill_button_style(p)),
            ]
            .spacing(8),
        ]
        .spacing(12)
        .width(Length::Fixed(420.0)),
    )
    .padding(24)
    .style(move |_| elevated_card_style(&p, 28.0))
    .into()
}

fn view_create_poll_modal<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let mut opts = column![].spacing(6);
    for (idx, opt) in app.poll_options_input.iter().enumerate() {
        opts = opts.push(
            text_input(&format!("Option {}", idx + 1), opt)
                .on_input(move |v| Message::PollOptionInputChanged { index: idx, text: v })
                .padding([8, 12])
                .size(13)
                .style(pill_input_style(p, 14.0)),
        );
    }

    container(
        column![
            modal_header("Create group poll", p),
            text_input("Ask a question…", &app.poll_question_input)
                .on_input(Message::PollQuestionChanged)
                .padding([10, 14])
                .size(14)
                .style(pill_input_style(p, 16.0)),
            opts,
            button(text("+ Add another option").size(12))
                .padding([6, 12])
                .on_press(Message::AddPollDraftOption)
                .style(tonal_button_style(p, false)),
            row![
                text("Allow multiple choices").size(13).color(p.on_surface),
                horizontal_space(),
                toggler(app.poll_allow_multiple)
                    .on_toggle(Message::SetPollAllowMultiple)
                    .style(m3_toggler_style(p)),
            ]
            .align_y(Alignment::Center),
            row![
                text("Members can add options").size(13).color(p.on_surface),
                horizontal_space(),
                toggler(app.poll_allow_add)
                    .on_toggle(Message::SetPollAllowAdd)
                    .style(m3_toggler_style(p)),
            ]
            .align_y(Alignment::Center),
            row![
                text("Anonymous voting").size(13).color(p.on_surface),
                horizontal_space(),
                toggler(app.poll_anonymous)
                    .on_toggle(Message::SetPollAnonymous)
                    .style(m3_toggler_style(p)),
            ]
            .align_y(Alignment::Center),
            row![
                horizontal_space(),
                button(text("Cancel").size(13))
                    .padding([8, 16])
                    .on_press(Message::CloseModal)
                    .style(outlined_button_style(p)),
                button(text("Create poll").size(13))
                    .padding([8, 20])
                    .on_press(Message::SubmitCreatePoll)
                    .style(pill_button_style(p)),
            ]
            .spacing(8),
        ]
        .spacing(10)
        .width(Length::Fixed(440.0)),
    )
    .padding(24)
    .style(move |_| elevated_card_style(&p, 28.0))
    .into()
}

fn view_history_sync_modal<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let hs = &app.history_sync;
    let running = matches!(
        hs.state.as_str(),
        "requesting" | "waiting" | "downloading" | "importing" | "running"
    );
    let progress = if hs.total > 0 {
        (hs.imported as f32 / hs.total as f32).clamp(0.0, 1.0)
    } else if running {
        0.35
    } else if hs.state == "done" {
        1.0
    } else {
        0.0
    };

    let mut log_col = column![].spacing(3);
    for line in &hs.log {
        log_col = log_col.push(text(line).size(11).color(p.on_surface_variant));
    }

    container(
        column![
            modal_header("Sync message history from phone", p),
            row![
                svg_icon(ICON_SYNC, 20.0, p.primary),
                text(if hs.message.is_empty() {
                    "Request full chat history from your Zalo mobile app."
                } else {
                    &hs.message
                })
                .size(13)
                .color(p.on_surface),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            wavy_progress_bar(progress, app.anim_phase, p),
            text(format!(
                "State: {} · Imported: {} / {}",
                if hs.state.is_empty() { "idle" } else { &hs.state },
                hs.imported,
                hs.total
            ))
            .size(12)
            .color(p.on_surface_variant),
            container(
                scrollable(log_col)
                    .height(Length::Fixed(180.0))
                    .style(m3_scrollable_style(p))
            )
            .padding(10)
            .width(Length::Fill)
            .style(move |_| card_style(p.surface_container, 14.0)),
            row![
                horizontal_space(),
                if running {
                    Element::from(
                        button(text("Cancel sync").size(13))
                            .padding([8, 18])
                            .on_press(Message::CancelHistorySync)
                            .style(danger_pill_button_style(p)),
                    )
                } else {
                    Element::from(
                        button(text("Start sync").size(13))
                            .padding([8, 20])
                            .on_press(Message::StartHistorySync)
                            .style(pill_button_style(p)),
                    )
                },
            ]
            .spacing(8),
        ]
        .spacing(12)
        .width(Length::Fixed(500.0)),
    )
    .padding(24)
    .style(move |_| elevated_card_style(&p, 28.0))
    .into()
}

fn view_saved_messages_modal<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let mut col = column![].spacing(8);
    for sm in &app.settings.saved_messages {
        col = col.push(
            container(
                column![
                    row![
                        text(format!("{} · {}", sm.thread_name, sm.from_name))
                            .size(12)
                            .color(p.primary),
                        horizontal_space(),
                        text(format_clock(sm.ts))
                            .size(11)
                            .color(p.on_surface_variant),
                        button(text("Remove").size(11))
                            .padding([3, 8])
                            .on_press(Message::RemoveSavedMessage(sm.id.clone()))
                            .style(outlined_button_style(p)),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                    text(&sm.text).size(13).color(p.on_surface),
                ]
                .spacing(4),
            )
            .padding([10, 14])
            .width(Length::Fill)
            .style(move |_| card_style(p.surface_container, 16.0)),
        );
    }
    if app.settings.saved_messages.is_empty() {
        col = col.push(
            text("No bookmarked messages yet. Click any message and tap Save.")
                .size(13)
                .color(p.on_surface_variant),
        );
    }

    container(
        column![
            modal_header("Saved messages", p),
            scrollable(col)
                .height(Length::Fixed(360.0))
                .style(m3_scrollable_style(p)),
        ]
        .spacing(12)
        .width(Length::Fixed(520.0)),
    )
    .padding(24)
    .style(move |_| elevated_card_style(&p, 28.0))
    .into()
}

fn view_lightbox_modal<'a>(
    app: &'a ZaloApp,
    url: &'a str,
    title: &'a str,
    p: M3Palette,
) -> Element<'a, Message> {
    let media_el: Element<'_, Message> = if let Some(bytes) = app.image_cache.get(url) {
        image::Image::new(crate::ui::widgets::cached_image(bytes))
            .width(Length::Fixed(720.0))
            .height(Length::Fixed(480.0))
            .content_fit(iced::ContentFit::Contain)
            .into()
    } else {
        container(text("Loading image…").size(14).color(p.on_surface_variant))
            .width(Length::Fixed(520.0))
            .height(Length::Fixed(320.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    };

    container(
        column![
            modal_header(title, p),
            horizontal_rule(1),
            media_el,
            row![
                horizontal_space(),
                button(text("Save to disk").size(13))
                    .padding([8, 16])
                    .on_press(Message::SaveMediaToDisk {
                        url: url.to_string(),
                        suggested_name: title.to_string(),
                    })
                    .style(tonal_button_style(p, true)),
                button(text("Open externally").size(13))
                    .padding([8, 16])
                    .on_press(Message::OpenExternalUrl(url.to_string()))
                    .style(outlined_button_style(p)),
            ]
            .spacing(8),
        ]
        .spacing(12)
        .max_width(780),
    )
    .padding(20)
    .style(move |_| elevated_card_style(&p, 28.0))
    .into()
}

fn view_mute_modal<'a>(tref: &'a ThreadRef, p: M3Palette) -> Element<'a, Message> {
    let options: [(&str, &str); 5] = [
        ("1 hour", "1h"),
        ("4 hours", "4h"),
        ("Until 8:00 AM", "until8am"),
        ("Until I turn it back on", "forever"),
        ("Unmute", "off"),
    ];
    let mut col = column![modal_header("Mute notifications", p)].spacing(4);
    for (label, code) in options {
        col = col.push(
            button(ty::body_large(label).color(p.on_surface))
                .width(Length::Fill)
                .padding([12, 12])
                .on_press(Message::MuteThread {
                    tref: tref.clone(),
                    duration: code.to_string(),
                })
                .style(menu_item_button_style(p, 16.0)),
        );
    }
    col = col.push(
        row![
            horizontal_space(),
            text_button("Cancel", p.primary, Message::CloseModal, p),
        ]
        .width(Length::Fill),
    );

    container(col.width(Length::Fixed(340.0)))
        .padding(24)
        .style(move |_| elevated_card_style(&p, 28.0))
        .into()
}

fn view_delete_modal<'a>(tref: &'a ThreadRef, p: M3Palette) -> Element<'a, Message> {
    container(
        column![
            modal_header("Delete conversation?", p),
            ty::body_medium("The chat history is deleted for you. Others in the chat still see it.")
                .color(p.on_surface_variant),
            row![
                horizontal_space(),
                text_button("Cancel", p.primary, Message::CloseModal, p),
                text_button("Delete", p.error, Message::ConfirmDeleteThread(tref.clone()), p),
            ]
            .spacing(8),
        ]
        .spacing(16)
        .width(Length::Fixed(380.0)),
    )
    .padding(24)
    .style(move |_| elevated_card_style(&p, 28.0))
    .into()
}

fn view_schedule_modal<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    container(
        column![
            modal_header("Schedule message", p),
            text(format!("Message: {}", app.composer_text))
                .size(13)
                .color(p.on_surface),
            text("Send after (minutes from now):")
                .size(12)
                .color(p.on_surface_variant),
            text_input("30", &app.schedule_delay_mins)
                .on_input(Message::ScheduleDelayChanged)
                .padding([10, 14])
                .size(13)
                .style(pill_input_style(p, 16.0)),
            row![
                horizontal_space(),
                button(text("Cancel").size(13))
                    .padding([8, 16])
                    .on_press(Message::CloseModal)
                    .style(outlined_button_style(p)),
                button(text("Schedule").size(13))
                    .padding([8, 20])
                    .on_press(Message::ConfirmScheduleSend)
                    .style(pill_button_style(p)),
            ]
            .spacing(8),
        ]
        .spacing(12)
        .width(Length::Fixed(380.0)),
    )
    .padding(24)
    .style(move |_| elevated_card_style(&p, 28.0))
    .into()
}

fn view_reminder_modal<'a>(
    app: &'a ZaloApp,
    thread_key: &'a str,
    thread_name: &'a str,
    body: &'a str,
    p: M3Palette,
) -> Element<'a, Message> {
    container(
        column![
            modal_header("Set reminder", p),
            text(format!("{thread_name}: {body}"))
                .size(13)
                .color(p.on_surface),
            text("Remind me in (minutes):")
                .size(12)
                .color(p.on_surface_variant),
            text_input("15", &app.reminder_delay_mins)
                .on_input(Message::ReminderDelayChanged)
                .padding([10, 14])
                .size(13)
                .style(pill_input_style(p, 16.0)),
            row![
                horizontal_space(),
                button(text("Cancel").size(13))
                    .padding([8, 16])
                    .on_press(Message::CloseModal)
                    .style(outlined_button_style(p)),
                button(text("Set reminder").size(13))
                    .padding([8, 18])
                    .on_press(Message::ConfirmSetReminder {
                        thread_key: thread_key.to_string(),
                        thread_name: thread_name.to_string(),
                        text: body.to_string(),
                    })
                    .style(pill_button_style(p)),
            ]
            .spacing(8),
        ]
        .spacing(12)
        .width(Length::Fixed(380.0)),
    )
    .padding(24)
    .style(move |_| elevated_card_style(&p, 28.0))
    .into()
}
