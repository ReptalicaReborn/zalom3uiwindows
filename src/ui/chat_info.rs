//! Chat info drawer (`320px`), matching `ChatInfoScreen.kt` on Android:
//! 92px hero avatar with a bold name and presence/members line, the private note, a connected row of tonal
//! quick actions (Search, Mute, Pin, Unread / VIP), then rounded `InfoSectionCard`s: shared media, invite link,
//! members, contact settings, chat color, wallpaper, labels, group settings, export, and the danger zone.
//!
//! Motion: the sections rise in with a short stagger when the drawer opens, accent swatches morph from
//! circle to rounded square with a ring that springs in, the invite-link switch springs, member and
//! note lists grow with presence and a rotating chevron, and every row has a hover layer and ripple.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{
    div, px, Animation, AnimationExt as _, AnyElement, Context, Div, InteractiveElement as _,
    IntoElement, ParentElement as _, prelude::FluentBuilder as _, SharedString, SpringAnimation, StatefulInteractiveElement as _,
    Styled as _, Window,
};

use crate::models::{message_timer_label, Attachment, ChatAccent, ThreadSummary, MESSAGE_TIMERS};
use crate::ui::chat::{clip_badges, missing_picture, open_media};
use crate::ui::icons::{
    svg_icon, svg_icon_rotated, ICON_BACK, ICON_BLOCK, ICON_CHECK, ICON_COPY, ICON_DELETE,
    ICON_DRAFTS, ICON_EDIT, ICON_EXPAND_MORE, ICON_EXPORT, ICON_LABEL, ICON_LINK, ICON_LOGOUT,
    ICON_MARK_UNREAD, ICON_MUTE, ICON_PALETTE, ICON_PERSON_REMOVE, ICON_PIN,
    ICON_PIN_OUTLINED, ICON_REMINDER, ICON_SEARCH, ICON_STAR, ICON_TIMER, ICON_UNMUTE,
};
use crate::ui::motion::{self, Motion};
use crate::ui::pictures::Picture;
use crate::ui::theme::{accent_swatch_color, hex, lerp_color, Color, M3Palette, Radius};
use crate::ui::thread_list::display_name;
use crate::ui::typography::{self as ty, BOLD, MEDIUM, SEMIBOLD};
use crate::ui::widgets::{
    avatar, col, hscroll_area, icon_button, m3_switch, pill_chip, pressable, row, rounded_image,
    scroll_area, Pressable,
};
use crate::ui::{InputOptions, Message, Question, ThreadInfoState, ZaloApp};

/// Sections that animate in on open (later ones are below the fold anyway).
const STAGGER_SECTIONS: usize = 6;
const STAGGER_STEP_MS: f32 = 55.0;
const RISE_MS: f32 = 280.0;
/// Members / notes shown before the "Show all" expander.
const MEMBERS_PREVIEW: usize = 6;
const NOTES_PREVIEW: usize = 3;
/// How many it shows at most: each row takes time to draw, whether it's in view or not.
const MEMBERS_LISTED: usize = 200;
/// Also of the rows in a card: `overflow_hidden` clips to a rectangle, so the highlight of the first
/// and last one would stick out at the card's corners.
const CARD_RADIUS: f32 = 24.0;
const MEMBER_ROW_H: f32 = 52.0;
const NOTE_ROW_H: f32 = 44.0;

/// The chat info pane for `thread` (320px drawer on wide windows, full pane on narrow ones).
pub fn view_chat_info(
    app: &ZaloApp,
    thread: &ThreadSummary,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let p = *p;
    let motion = app.motion();
    let key = thread.key();
    let is_group = thread.kind == "group";
    let tref = thread.thread_ref();
    let info = app.thread_info.get(&key);
    // Group actions Zalo would refuse from this account stay hidden (see `ThreadInfoState`).
    let allowed = |check: fn(&ThreadInfoState) -> bool| info.is_none_or(check);
    let rid = |s: &str| SharedString::from(format!("ci-{key}-{s}"));

    let top_bar = row()
        .h(px(64.0))
        .px(px(4.0))
        .gap(px(8.0))
        .flex_none()
        .child(icon_button("ci-back", ICON_BACK, p.on_surface, &p, Message::ToggleChatInfo, cx))
        .child(ty::title_large("Chat info").text_color(p.on_surface));

    let mut sections: Vec<AnyElement> = Vec::new();

    // ---- Hero: 92px avatar, `headlineSmall` Bold name, presence / members.
    let display_name = display_name(app, thread);
    // The field to change it starts with the name, unless names are hidden.
    let name_in_field = if app.settings.hide_names { "" } else { thread.name.as_str() };
    let subtitle = if is_group {
        let count = info.and_then(ThreadInfoState::member_count);
        Some(count.map_or("Group conversation".to_string(), |count| format!("{count} members")))
    } else {
        info.and_then(|i| i.last_online)
            .filter(|&t| t > 0)
            .map(|t| presence(t, crate::utils::now_ms()))
    };
    let mut hero = div()
        .w_full()
        .px(px(24.0))
        .py(px(4.0))
        .flex()
        .flex_col()
        .items_center()
        .child(avatar(
            &thread.name,
            app.avatar_image(&thread.avatar),
            &key,
            is_group,
            92.0,
            app.settings.hide_avatars,
            &p,
        ))
        .child(
            ty::headline_small(display_name.clone())
                .mt(px(6.0))
                .font_weight(BOLD)
                .text_color(p.on_surface)
                .text_center()
                .max_w_full(),
        );
    if let Some(s) = subtitle {
        hero = hero.child(ty::body_medium(s).text_color(p.on_surface_variant));
    }
    if thread.is_muted() {
        hero = hero.child(ty::label_medium("Muted").text_color(p.on_surface_variant));
    }
    sections.push(hero.into_any_element());

    // ---- Private note (`ChatNoteCard`).
    let current_note = app.settings.chat_notes.get(&key).cloned().unwrap_or_default();
    let note_key = key.clone();
    let note_input = app.text_input(
        format!("chat-note-{key}"),
        &current_note,
        InputOptions::placeholder("Add a note about this chat…"),
        move |s| Message::UpdateChatNote {
            thread_key: note_key.clone(),
            note: s,
        },
        None,
        window,
        cx,
    );
    sections.push(
        info_card(
            div()
                .flex()
                .flex_col()
                .child(card_title("Private note", Some("Only you can see this".to_string()), &p))
                .child(
                    div().px(px(16.0)).pb(px(16.0)).child(
                        row()
                            .h(px(44.0))
                            .px(px(5.0))
                            .rounded(px(16.0))
                            .bg(p.surface_container_high)
                            .text_color(p.on_surface)
                            .child(crate::ui::widgets::bare_input(&note_input)),
                    ),
                ),
            &p,
        )
        .into_any_element(),
    );

    // ---- Connected tonal quick actions.
    let muted = thread.is_muted();
    let mut actions: Vec<(&'static str, &'static str, bool, Message)> = vec![
        (ICON_SEARCH, "Search", false, Message::ToggleInChatSearch),
        (
            if muted { ICON_MUTE } else { ICON_UNMUTE },
            if muted { "Unmute" } else { "Mute" },
            muted,
            if muted {
                Message::MuteThread {
                    tref: tref.clone(),
                    duration: None,
                }
            } else {
                Message::OpenMuteModal(tref.clone())
            },
        ),
        (
            if thread.pinned { ICON_PIN } else { ICON_PIN_OUTLINED },
            if thread.pinned { "Unpin" } else { "Pin" },
            thread.pinned,
            Message::TogglePinThread {
                tref: tref.clone(),
                pinned: !thread.pinned,
            },
        ),
    ];
    if thread.unread > 0 {
        actions.push((ICON_DRAFTS, "Read", false, Message::MarkThreadRead(tref.clone())));
    } else {
        actions.push((ICON_MARK_UNREAD, "Unread", false, Message::MarkThreadUnread(tref.clone())));
    }
    let is_vip = app.settings.vip_chats.contains(&key);
    actions.push((ICON_STAR, "VIP", is_vip, Message::ToggleVipChat(key.clone())));
    let count = actions.len();
    let mut quick = row().w_full().px(px(8.0)).gap(px(4.0));
    for (idx, (icon, label, checked, msg)) in actions.into_iter().enumerate() {
        quick = quick.child(quick_action(
            rid(&format!("quick-{idx}")),
            icon,
            label,
            checked,
            idx,
            count,
            msg,
            &p,
            motion,
            cx,
        ));
    }
    sections.push(quick.into_any_element());

    // ---- Shared media.
    let media: Vec<&Attachment> = app
        .messages_by_thread
        .get(&key)
        .into_iter()
        .flat_map(|msgs| msgs.iter().rev())
        .filter(|m| !m.recalled)
        .filter_map(|m| m.attachment.as_ref())
        .filter(|att| matches!(att.kind.as_deref(), Some("photo" | "gif" | "video")) && att.display_image_url().is_some())
        .collect();
    let mut media_card = div().flex().flex_col().child(card_title(
        "Shared media",
        (!media.is_empty()).then(|| media.len().to_string()),
        &p,
    ));
    if media.is_empty() {
        media_card = media_card.child(
            div()
                .px(px(18.0))
                .pb(px(16.0))
                .child(ty::body_medium("No shared photos or videos yet").text_color(p.on_surface_variant)),
        );
    } else {
        let mut strip = hscroll_area(rid("media-strip")).gap(px(8.0)).px(px(16.0)).pb(px(16.0));
        for (idx, att) in media.into_iter().take(20).enumerate() {
            let url = att.display_image_url().unwrap_or_default();
            let (visual, to_load) = match app.image(url) {
                Some(image) => (rounded_image(image, 88.0, 88.0, Radius::all(14.0)), None),
                // A clip plays without its preview.
                None if att.clip_url().is_some() => (div().into_any_element(), None),
                None => {
                    let (what, to_load) = missing_picture(app, url, &p);
                    (what.into_any_element(), to_load)
                }
            };
            let tile = pressable(rid(&format!("media-{idx}")), p.on_surface)
                .surface(p.surface_container_highest)
                .radius(14.0)
                .pressed_radius(20.0)
                .motion(motion)
                .size(px(88.0))
                .flex_none()
                .overflow_hidden()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .on_click_msg(to_load.unwrap_or_else(|| open_media(att)), cx)
                .child(visual);
            strip = strip.child(tile.children(clip_badges(att, 32.0)));
        }
        media_card = media_card.child(strip);
    }
    sections.push(info_card(media_card, &p).into_any_element());

    // ---- Disappearing messages (shared by 1:1 and group cards).
    let timer = app.message_timer(&tref);
    let timer_label = timer.map_or("Off", message_timer_label);
    let timer_chips = |cx: &Context<ZaloApp>| {
        let choices = MESSAGE_TIMERS.map(|(label, ms)| (label, Some(ms)));
        let chips = [("Off", None)].into_iter().chain(choices).map(|(label, choice)| {
            pill_chip(
                rid(&format!("timer-{label}")),
                label,
                timer == choice,
                &p,
                Message::SetMessageTimer { tref: tref.clone(), timer: choice },
                cx,
            )
        });
        // The core has a timer for these only.
        let applies_to = "For the texts, links and contacts you send from now on. Files and stickers stay.";
        col()
            .gap(px(10.0))
            .pl(px(52.0))
            .pr(px(16.0))
            .pb(px(14.0))
            .child(row().flex_wrap().gap(px(6.0)).children(chips))
            .child(ty::body_small(applies_to).text_color(p.on_surface_variant))
    };

    if is_group {
        // ---- Invite link (`GroupInviteLinkCard`), with a springing switch.
        let link_info = info.and_then(|i| i.group_link.as_ref());
        let link_enabled = link_info.is_some_and(|l| l.enabled);
        let link_url = link_info.and_then(|l| l.link.clone()).unwrap_or_default();
        let can_manage_link = allowed(ThreadInfoState::can_manage_link);
        let show_link_card = can_manage_link || (link_enabled && !link_url.is_empty());
        let toggle_link = Message::ToggleGroupLink {
            group_id: thread.id.clone(),
            enable: !link_enabled,
        };
        let link_header = |el: Div| {
            el.child(svg_icon(ICON_LINK, 22.0, p.on_surface)).child(
                ty::body_large("Invite link")
                    .flex_1()
                    .font_weight(MEDIUM)
                    .text_color(p.on_surface),
            )
        };
        // The owner and deputies get the on/off switch; members only see (and copy) a live link.
        let mut link_card = div().flex().flex_col();
        if can_manage_link {
            link_card = link_card.child(
                pressable(rid("invite-link"), p.on_surface)
                    .radius(CARD_RADIUS)
                    .motion(motion)
                    .w_full()
                    .px(px(18.0))
                    .py(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.0))
                    .on_click_msg(toggle_link, cx)
                    .child(link_header(row().flex_1().min_w(px(0.0)).gap(px(14.0))))
                    // The row itself toggles; the switch only mirrors the state (matches settings.rs).
                    .child(m3_switch(rid("invite-switch"), link_enabled, &p, motion, Message::Noop, cx)),
            );
        } else if link_enabled && !link_url.is_empty() {
            link_card = link_card.child(link_header(
                row().w_full().h(px(52.0)).px(px(18.0)).gap(px(14.0)),
            ));
        }
        if link_enabled && !link_url.is_empty() {
            link_card = link_card.child(
                row()
                    .pl(px(18.0))
                    .pr(px(8.0))
                    .pb(px(10.0))
                    .gap(px(4.0))
                    .child(
                        ty::body_medium(link_url.clone())
                            .flex_1()
                            .min_w(px(0.0))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_color(p.primary),
                    )
                    .child(icon_button(
                        rid("copy-link"),
                        ICON_COPY,
                        p.on_surface_variant,
                        &p,
                        Message::CopyText(link_url),
                        cx,
                    )),
            );
        }
        if show_link_card {
            sections.push(info_card(link_card, &p).into_any_element());
        }

        // ---- Members.
        if let Some(info) = info {
            if let Some(count) = info.member_count() {
                let mut card = div().flex().flex_col().child(
                    row()
                        .w_full()
                        .pt(px(12.0))
                        .pl(px(18.0))
                        .pr(px(10.0))
                        .pb(px(6.0))
                        .gap(px(8.0))
                        .child(
                            ty::title_small(format!("{count} members, you included"))
                                .flex_1()
                                .font_weight(SEMIBOLD)
                                .text_color(p.on_surface),
                        )
                        .child(text_button(
                            rid("members-add"),
                            "+ Add",
                            &p,
                            motion,
                            Message::OpenAddGroupMembers {
                                group_id: thread.id.clone(),
                                group_name: display_name.clone(),
                            },
                            cx,
                        )),
                );
                let can_manage_deputies = info.can_manage_deputies();
                let can_remove_members = info.can_remove_members();
                let own_id = app.status.own_id.as_deref();
                let shown = info.members.len().min(MEMBERS_LISTED);
                let member_rows: Vec<AnyElement> = info
                    .members
                    .iter()
                    .take(shown)
                    .enumerate()
                    .map(|(idx, m)| {
                        let is_dep = info.deputies.contains(&m.id);
                        let is_creator = info.creator_id.as_deref() == Some(m.id.as_str());
                        let is_self_user = own_id == Some(m.id.as_str());
                        // Owner can remove anyone except creator/self; deputies can remove plain members.
                        let can_remove = can_remove_members
                            && !is_creator
                            && !is_self_user
                            && (can_manage_deputies || !is_dep);
                        member_row(
                            rid(&format!("member-{idx}")),
                            &m.id,
                            &m.name,
                            app.person_image(&m.id),
                            is_dep,
                            is_creator,
                            can_manage_deputies && !is_self_user,
                            can_remove,
                            &thread.id,
                            app.settings.hide_avatars,
                            &p,
                            motion,
                            cx,
                        )
                    })
                    .collect();
                card = card.child(expandable(
                    rid("members-more"),
                    member_rows,
                    MEMBERS_PREVIEW,
                    MEMBER_ROW_H,
                    match info.members.len() {
                        all if all > shown => format!("{shown} of {all} members"),
                        all => format!("all {all} members"),
                    },
                    &p,
                    motion,
                    window,
                    cx,
                ));
                sections.push(info_card(card, &p).into_any_element());
            }
        }
    } else {
        // ---- Contact settings: nickname and disappearing messages.
        let save = Message::SaveFriendAlias(thread.id.clone());
        let (button, change) = match app.alias_input.as_deref().map(str::trim) {
            Some("") => ("Reset", Some(Message::ResetFriendAlias(thread.id.clone()))),
            Some(typed) if typed != name_in_field.trim() => ("Save", Some(save.clone())),
            _ => ("Save", None),
        };
        let alias_input = app.text_input(
            "alias",
            app.alias_input.as_deref().unwrap_or(name_in_field),
            InputOptions::placeholder("Nickname"),
            Message::AliasInputChanged,
            change.clone(),
            window,
            cx,
        );
        let alias = row()
            .w_full()
            .pl(px(18.0))
            .pr(px(8.0))
            .py(px(10.0))
            .gap(px(14.0))
            .child(svg_icon(ICON_EDIT, 22.0, p.on_surface))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .ml(px(-9.0))
                    .text_color(p.on_surface)
                    .child(crate::ui::widgets::bare_input(&alias_input)),
            )
            .child(
                text_button(rid("alias-save"), button, &p, motion, change.clone().unwrap_or(save), cx)
                    .disabled(change.is_none()),
            );
        sections.push(
            info_card(
                div()
                    .flex()
                    .flex_col()
                    .child(alias)
                    .child(divider(&p))
                    .child(info_row(
                        None,
                        ICON_TIMER,
                        "Disappearing messages",
                        Some(timer_label.to_string()),
                        false,
                        None,
                        &p,
                        motion,
                        cx,
                    ))
                    .child(timer_chips(cx)),
                &p,
            )
            .into_any_element(),
        );

        // ---- Groups in common (from `GET /api/threads/user/{id}/info` -> `commonGroups`).
        if let Some(info) = info {
            let common_groups: Vec<&ThreadSummary> =
                info.common_groups.iter().filter(|g| !app.out_of_sight(&g.key())).collect();
            let common_group_count = common_groups.len();
            if common_group_count > 0 {
                let mut cg_card = div().flex().flex_col().child(card_title(
                    "Groups in common",
                    Some(common_group_count.to_string()),
                    &p,
                ));
                let cg_rows: Vec<AnyElement> = common_groups
                    .into_iter()
                    .enumerate()
                    .map(|(idx, g)| {
                        let g_name = if g.name.is_empty() {
                            g.id.clone()
                        } else {
                            g.name.clone()
                        };
                        pressable(rid(&format!("common-group-{idx}")), p.on_surface)
                            .radius(CARD_RADIUS)
                            .motion(motion)
                            .w_full()
                            .h(px(MEMBER_ROW_H))
                            .px(px(16.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(12.0))
                            .on_click_msg(Message::OpenChat(g.clone()), cx)
                            .child(avatar(
                                &g_name,
                                app.avatar_image(&g.avatar),
                                &g.key(),
                                true,
                                36.0,
                                app.settings.hide_avatars,
                                &p,
                            ))
                            .child(
                                ty::body_large(g_name)
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_color(p.on_surface),
                            )
                            .into_any_element()
                    })
                    .collect();
                cg_card = cg_card.child(expandable(
                    rid("common-groups-more"),
                    cg_rows,
                    MEMBERS_PREVIEW,
                    MEMBER_ROW_H,
                    format!("all {common_group_count} groups"),
                    &p,
                    motion,
                    window,
                    cx,
                ));
                sections.push(info_card(cg_card, &p).into_any_element());
            }
        }
    }

    // ---- Chat color (`ChatAccentCard`): wrapping grid of swatches so every color is visible
    // and clickable inside the 320px drawer (no hidden horizontal scroll).
    let current_override = app.settings.chat_accents.get(&key).copied();
    let mut swatches = div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .px(px(12.0))
        .pb(px(16.0))
        .child(accent_default_chip(
            rid("accent-default"),
            current_override.is_none(),
            key.clone(),
            &p,
            motion,
            cx,
        ));
    for accent in ChatAccent::ALL {
        swatches = swatches.child(accent_swatch(
            rid(&format!("accent-{}", accent.key())),
            accent,
            current_override == Some(accent),
            key.clone(),
            &p,
            motion,
            cx,
        ));
    }
    sections.push(
        info_card(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .pt(px(16.0))
                        .px(px(18.0))
                        .pb(px(12.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(ty::title_small("Chat color").font_weight(SEMIBOLD).text_color(p.on_surface))
                        .child(
                            ty::body_small(
                                current_override
                                    .map(|a| a.label())
                                    .unwrap_or("Using app default"),
                            )
                            .text_color(p.on_surface_variant),
                        ),
                )
                .child(swatches),
            &p,
        )
        .into_any_element(),
    );

    // ---- Wallpaper and labels (Windows extras), in the same card style.
    let has_chat_wp = app.settings.per_chat_wallpapers.contains_key(&key);
    let mut look = div().flex().flex_col().child(info_row(
        Some(rid("wallpaper")),
        ICON_PALETTE,
        "Chat wallpaper",
        Some(if has_chat_wp { "Custom" } else { "Default" }.to_string()),
        false,
        Some(Message::PickChatWallpaper(Some(key.clone()))),
        &p,
        motion,
        cx,
    ));
    if has_chat_wp {
        look = look.child(divider(&p)).child(info_row(
            Some(rid("wallpaper-clear")),
            ICON_DELETE,
            "Remove wallpaper",
            None,
            false,
            Some(Message::ClearChatWallpaper(Some(key.clone()))),
            &p,
            motion,
            cx,
        ));
    }
    if app.settings.labels_enabled && !app.labels.is_empty() {
        let mut chips = hscroll_area(rid("label-chips")).gap(px(6.0)).pl(px(52.0)).pr(px(16.0)).pb(px(14.0));
        for lbl in &app.labels {
            let assigned = lbl.has_thread(&thread.kind, &thread.id);
            chips = chips.child(pill_chip(
                rid(&format!("label-{}", lbl.id)),
                format!("{} {}", lbl.emoji, lbl.text).trim().to_string(),
                assigned,
                &p,
                Message::ToggleThreadLabel {
                    label_id: lbl.id,
                    thread: tref.clone(),
                },
                cx,
            ));
        }
        look = look
            .child(divider(&p))
            .child(info_row(None, ICON_LABEL, "Labels", None, false, None, &p, motion, cx))
            .child(chips);
    }
    sections.push(info_card(look, &p).into_any_element());

    if is_group {
        // ---- Group settings: the group's board, disappearing messages, rename, leave.
        let mut board_notes: Vec<_> = info.map(|i| i.board_notes.iter().collect()).unwrap_or_default();
        board_notes.sort_by_key(|note| !note.pinned);
        let note_count = board_notes.len();
        let can_pin_note = allowed(ThreadInfoState::can_pin_note);
        let can_rename = allowed(ThreadInfoState::can_rename_group);
        let note_input = can_pin_note.then(|| {
            inline_input(
                app,
                "group-note",
                "Pin a note for the group…",
                &app.group_note_input,
                Message::GroupNoteInputChanged,
                Message::CreateGroupNote(thread.id.clone()),
                "Pin",
                rid("group-note-pin"),
                &p,
                motion,
                window,
                cx,
            )
        });
        let note_rows: Vec<AnyElement> = board_notes
            .iter()
            .take(50)
            .map(|note| {
                div()
                    .h(px(NOTE_ROW_H))
                    .pl(px(52.0))
                    .pr(px(16.0))
                    .pb(px(6.0))
                    .child(
                        div()
                            .size_full()
                            .px(px(12.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .rounded(px(12.0))
                            .bg(p.surface_container_high)
                            .children(note.pinned.then(|| svg_icon(ICON_PIN, 16.0, p.primary)))
                            .child(
                                ty::body_medium(note.title.clone())
                                    .truncate()
                                    .text_color(p.on_surface),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        let rename_input = can_rename.then(|| {
            inline_input(
                app,
                "group-rename",
                "New group name",
                app.group_rename_input.as_deref().unwrap_or(name_in_field),
                Message::GroupRenameInputChanged,
                Message::RenameGroup(thread.id.clone()),
                "Rename",
                rid("group-rename-go"),
                &p,
                motion,
                window,
                cx,
            )
        });
        let mut group_card = div()
            .flex()
            .flex_col()
            .child(info_row(
                None,
                ICON_PIN_OUTLINED,
                "Group board",
                Some(match note_count {
                    0 => "None".to_string(),
                    n => n.to_string(),
                }),
                false,
                None,
                &p,
                motion,
                cx,
            ))
            .children(note_input);
        if !note_rows.is_empty() {
            let all = format!("all {} notes", note_rows.len());
            group_card = group_card.child(expandable(
                rid("notes-more"),
                note_rows,
                NOTES_PREVIEW,
                NOTE_ROW_H,
                all,
                &p,
                motion,
                window,
                cx,
            ));
        }
        group_card = group_card
            .child(divider(&p))
            .child(info_row(
                None,
                ICON_TIMER,
                "Disappearing messages",
                Some(timer_label.to_string()),
                false,
                None,
                &p,
                motion,
                cx,
            ))
            .child(timer_chips(cx));
        if let Some(rename_input) = rename_input {
            group_card = group_card
                .child(divider(&p))
                .child(info_row(None, ICON_EDIT, "Rename group", None, false, None, &p, motion, cx))
                .child(rename_input);
        }
        for (id, label, silent, text) in [
            ("leave", "Leave group", false, "You won't get its messages any more, and the chat is removed here."),
            (
                "leave-silent",
                "Leave silently",
                true,
                "You won't get its messages any more, and the chat is removed here. Only the group's owner \
                 and deputies are told.",
            ),
        ] {
            let leave = Message::LeaveGroup { group_id: thread.id.clone(), silent };
            group_card = group_card.child(divider(&p)).child(info_row(
                Some(rid(id)),
                ICON_LOGOUT,
                label,
                None,
                true,
                Some(Message::ask(format!("Leave {display_name}?"), text, "Leave", leave)),
                &p,
                motion,
                cx,
            ));
        }
        sections.push(info_card(group_card, &p).into_any_element());
    }

    // ---- Reminder and export.
    let export = |fmt: &str| Message::ExportChat {
        tref: tref.clone(),
        thread_name: thread.name.clone(),
        format: fmt.to_string(),
    };
    let mut tools = div().flex().flex_col().child(info_row(
        Some(rid("reminder")),
        ICON_REMINDER,
        "Remind me about this chat",
        None,
        false,
        Some(Message::OpenReminderModal {
            thread_key: key.clone(),
            thread_name: thread.name.clone(),
            text: String::new(),
        }),
        &p,
        motion,
        cx,
    ));
    for (id, label, ext, fmt) in [
        ("export-txt", "Export as text", ".txt", "txt"),
        ("export-html", "Export as web page", ".html", "html"),
        ("export-json", "Export as JSON", ".json", "json"),
        ("export-zip", "Export with photos", ".zip", "zip"),
    ] {
        tools = tools.child(divider(&p)).child(info_row(
            Some(rid(id)),
            ICON_EXPORT,
            label,
            Some(ext.to_string()),
            false,
            Some(export(fmt)),
            &p,
            motion,
            cx,
        ));
    }
    sections.push(info_card(tools, &p).into_any_element());

    // ---- Danger zone.
    let mut danger = div().flex().flex_col();
    if !is_group {
        let blocked = app.settings.blocked_users.contains(&thread.id);
        let block = Message::BlockUser { user_id: thread.id.clone(), block: !blocked };
        let (label, block) = if blocked {
            ("Unblock user", block)
        } else {
            let text = "They won't be able to message or call you on Zalo until you unblock them.";
            ("Block user", Message::ask(format!("Block {display_name}?"), text, "Block", block))
        };
        let unfriend = Message::ask(
            format!("Unfriend {display_name}?"),
            "You will be removed from each other's Zalo friends list.",
            "Unfriend",
            Message::RemoveFriend(thread.id.clone()),
        );
        danger = danger
            .child(info_row(Some(rid("block")), ICON_BLOCK, label, None, !blocked, Some(block), &p, motion, cx))
            .child(divider(&p))
            .child(info_row(
                Some(rid("unfriend")),
                ICON_PERSON_REMOVE,
                "Unfriend",
                None,
                true,
                Some(unfriend),
                &p,
                motion,
                cx,
            ))
            .child(divider(&p));
    }
    danger = danger.child(info_row(
        Some(rid("delete")),
        ICON_DELETE,
        "Delete conversation",
        None,
        true,
        Some(Message::Ask(Question::delete_chat(tref.clone()))),
        &p,
        motion,
        cx,
    ));
    sections.push(info_card(danger, &p).into_any_element());

    // ---- Assemble: staggered rise for the first sections.
    let mut body = div().w_full().flex().flex_col().gap(px(16.0)).pt(px(4.0)).pb(px(28.0));
    for (idx, section) in sections.into_iter().enumerate() {
        body = body.child(rise(section, rid(&format!("sec-{idx}")), idx, motion));
    }

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(p.background)
        .text_color(p.on_surface)
        .child(top_bar)
        .child(
            scroll_area(rid("scroll"))
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .child(body),
        )
        .into_any_element()
}

fn presence(last_online: i64, now: i64) -> String {
    let ms = if last_online < 100_000_000_000 {
        last_online * 1000
    } else {
        last_online
    };
    let mins = (now - ms).max(0) / 60_000;
    match mins {
        0..=4 => "Active now".to_string(),
        5..=59 => format!("Active {mins}m ago"),
        60..=1439 => format!("Active {}h ago", mins / 60),
        _ => format!("Active {}d ago", mins / 1440),
    }
}

/// Fades and lifts a section into place with a delay by `index`, once, when it mounts.
fn rise(el: AnyElement, id: SharedString, index: usize, motion: Motion) -> AnyElement {
    if index >= STAGGER_SECTIONS || motion.reduced {
        return div().w_full().child(el).into_any_element();
    }
    let delay = index as f32 * STAGGER_STEP_MS;
    let total = delay + RISE_MS;
    div()
        .w_full()
        .child(el)
        .with_animation(
            id,
            Animation::new(Duration::from_millis(total as u64)),
            move |el, t| {
                let local = ((t * total - delay) / RISE_MS).clamp(0.0, 1.0);
                let e = 1.0 - (1.0 - local).powi(3);
                el.opacity(e).relative().top(px((1.0 - e) * 20.0))
            },
        )
        .into_any_element()
}

/// `InfoSectionCard`: 24px rounded `surfaceContainerLow`, 16px from the drawer edges.
fn info_card(content: Div, p: &M3Palette) -> Div {
    div().w_full().px(px(16.0)).child(
        div()
            .w_full()
            .overflow_hidden()
            .rounded(px(CARD_RADIUS))
            .bg(p.surface_container_low)
            .child(content.w_full()),
    )
}

/// Card heading: `titleSmall` SemiBold with an optional trailing count or hint.
fn card_title(title: &str, trailing: Option<String>, p: &M3Palette) -> Div {
    let mut r = row()
        .w_full()
        .pt(px(16.0))
        .px(px(18.0))
        .pb(px(10.0))
        .child(
            ty::title_small(title.to_string())
                .flex_1()
                .font_weight(SEMIBOLD)
                .text_color(p.on_surface),
        );
    if let Some(t) = trailing {
        r = r.child(ty::label_large(t).text_color(p.on_surface_variant));
    }
    r
}

fn divider(p: &M3Palette) -> Div {
    div()
        .w_full()
        .px(px(16.0))
        .child(div().h(px(1.0)).w_full().bg(p.outline_variant.alpha(0.5)))
}

/// `InfoActionRow`: 22px icon, `bodyLarge` Medium label, optional trailing value. Pass an `id` and
/// message to make it a pressable row.
#[allow(clippy::too_many_arguments)]
fn info_row(
    id: Option<SharedString>,
    icon: &'static str,
    label: &str,
    trailing: Option<String>,
    destructive: bool,
    on_press: Option<Message>,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let tint = if destructive { p.error } else { p.on_surface };
    match (id, on_press) {
        (Some(id), Some(msg)) => pressable(id, tint)
            .radius(CARD_RADIUS)
            .motion(motion)
            .on_click_msg(msg, cx)
            .w_full()
            .px(px(18.0))
            .py(px(16.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(14.0))
            .child(svg_icon(icon, 22.0, tint))
            .child(info_label(label, tint))
            .when_some(trailing, |el, t| el.child(ty::body_medium(t).text_color(p.on_surface_variant)))
            .into_any_element(),
        _ => div()
            .w_full()
            .px(px(18.0))
            .py(px(16.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(14.0))
            .child(svg_icon(icon, 22.0, tint))
            .child(info_label(label, tint))
            .when_some(trailing, |el, t| el.child(ty::body_medium(t).text_color(p.on_surface_variant)))
            .into_any_element(),
    }
}

fn info_label(label: &str, tint: Color) -> Div {
    ty::body_large(label.to_string())
        .flex_1()
        .min_w(px(0.0))
        .font_weight(MEDIUM)
        .text_color(tint)
}

/// A small text button (`Save`, `Pin`, `Rename`) in `primary`.
fn text_button(
    id: SharedString,
    label: &str,
    p: &M3Palette,
    motion: Motion,
    msg: Message,
    cx: &Context<ZaloApp>,
) -> Pressable {
    pressable(id, p.primary)
        .radius(20.0)
        .motion(motion)
        .h(px(36.0))
        .px(px(12.0))
        .flex_none()
        .flex()
        .items_center()
        .on_click_msg(msg, cx)
        .child(ty::label_large(label.to_string()).text_color(p.primary).whitespace_nowrap())
}

/// A text field with an action, indented under an `InfoActionRow`.
#[allow(clippy::too_many_arguments)]
fn inline_input(
    app: &ZaloApp,
    key: &'static str,
    placeholder: &'static str,
    value: &str,
    on_change: fn(String) -> Message,
    on_submit: Message,
    action: &'static str,
    action_id: SharedString,
    p: &M3Palette,
    motion: Motion,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let input = app.text_input(
        key,
        value,
        InputOptions::placeholder(placeholder),
        on_change,
        Some(on_submit.clone()),
        window,
        cx,
    );
    row()
        .w_full()
        .pl(px(52.0))
        .pr(px(10.0))
        .pb(px(12.0))
        .gap(px(4.0))
        .child(
            row()
                .flex_1()
                .min_w(px(0.0))
                .h(px(40.0))
                .px(px(3.0))
                .rounded_full()
                .bg(p.surface_container_high)
                .text_color(p.on_surface)
                .child(crate::ui::widgets::bare_input(&input)),
        )
        .child(text_button(action_id, action, p, motion, on_submit, cx))
        .into_any_element()
}

/// `QuickActionButton`: a tonal toggle in a connected group (icon over `labelSmall`).
#[allow(clippy::too_many_arguments)]
fn quick_action(
    id: SharedString,
    icon: &'static str,
    label: &'static str,
    checked: bool,
    index: usize,
    count: usize,
    msg: Message,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let (bg, fg) = if checked {
        (p.secondary, p.on_secondary)
    } else {
        (p.secondary_container, p.on_secondary_container)
    };
    let pill = 16.0;
    let radius = if checked || count <= 1 {
        Radius::all(pill)
    } else if index == 0 {
        Radius { top_left: pill, bottom_left: pill, top_right: 8.0, bottom_right: 8.0 }
    } else if index + 1 == count {
        Radius { top_left: 8.0, bottom_left: 8.0, top_right: pill, bottom_right: pill }
    } else {
        Radius::all(8.0)
    };
    pressable(id, fg)
        .surface(bg)
        .radius(radius)
        .motion(motion)
        .flex_1()
        .min_w(px(0.0))
        .py(px(10.0))
        .px(px(2.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(4.0))
        .text_color(fg)
        .on_click_msg(msg, cx)
        .child(svg_icon(icon, 20.0, fg))
        .child(
            ty::label_small(label)
                .text_color(fg)
                .max_w_full()
                .truncate(),
        )
        .into_any_element()
}

/// The "Default" choice of `ChatAccentCard`: 44px tall, check when selected.
fn accent_default_chip(
    id: SharedString,
    selected: bool,
    key: String,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let (bg, fg, border) = if selected {
        (p.primary_container, p.on_primary_container, p.primary)
    } else {
        (p.surface_container_high, p.on_surface_variant, p.outline_variant)
    };
    let mut chip = pressable(id, fg)
        .surface(bg)
        .radius(if selected { 14.0 } else { 22.0 })
        .motion(motion)
        .h(px(44.0))
        .px(px(8.0))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .border(px(if selected { 1.5 } else { 1.0 }))
        .border_color(border)
        .text_color(fg)
        .on_click_msg(
            Message::SetChatAccent {
                thread_key: key,
                accent: None,
            },
            cx,
        );
    if selected {
        chip = chip.child(svg_icon(ICON_CHECK, 18.0, fg));
    }
    chip.child(ty::label_large("Default").text_color(fg).whitespace_nowrap())
        .into_any_element()
}

/// A 44px accent swatch: a circle that morphs to a 14px-rounded square with a check and a ring that
/// spring in when selected.
fn accent_swatch(
    id: SharedString,
    accent: ChatAccent,
    selected: bool,
    key: String,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let swatch = accent_swatch_color(accent);
    let check = if accent == ChatAccent::Gold { hex(0x1A1206) } else { Color::WHITE };
    let ring = p.on_surface;
    let msg = Message::SetChatAccent {
        thread_key: key,
        accent: if selected { None } else { Some(accent) },
    };
    div()
        .id(id.clone())
        .size(px(44.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .on_click(ZaloApp::on_click(msg, cx))
        .with_spring(
            SharedString::from(format!("{id}-sel")),
            SpringAnimation::new(motion.fast_spatial()).to(if selected { 1.0_f32 } else { 0.0 }),
            move |el, t: f32| {
                let tc = t.clamp(0.0, 1.0);
                el.rounded(px(22.0 - 8.0 * t))
                    .bg(swatch)
                    .border_2()
                    .border_color(lerp_color(swatch, ring, tc))
                    .child(div().opacity(tc).child(svg_icon(ICON_CHECK, 22.0, check)))
            },
        )
        .into_any_element()
}

/// One member row with a ripple, creator / deputy badges and, for the group's owner, the deputy
/// toggle.
#[allow(clippy::too_many_arguments)]
fn member_row(
    id: SharedString,
    user_id: &str,
    name: &str,
    picture: Option<Picture>,
    is_deputy: bool,
    is_creator: bool,
    can_manage_deputies: bool,
    can_remove: bool,
    group_id: &str,
    hide_avatars: bool,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> AnyElement {
    let mut name_col = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .child(ty::body_large(name.to_string()).truncate().text_color(p.on_surface));
    if is_creator {
        name_col = name_col.child(ty::label_small("Creator").text_color(p.tertiary));
    } else if is_deputy {
        name_col = name_col.child(ty::label_small("Deputy").text_color(p.primary));
    }
    let mut r = pressable(id.clone(), p.on_surface)
        .radius(CARD_RADIUS)
        .motion(motion)
        .w_full()
        .h(px(MEMBER_ROW_H))
        .pl(px(16.0))
        .pr(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(avatar(name, picture, &format!("user:{user_id}"), false, 36.0, hide_avatars, p))
        .child(name_col);
    if can_manage_deputies && !is_creator {
        r = r.child(text_button(
            SharedString::from(format!("{id}-dep")),
            if is_deputy { "Demote" } else { "Promote" },
            p,
            motion,
            Message::ToggleGroupDeputy {
                group_id: group_id.to_string(),
                user_id: user_id.to_string(),
                add: !is_deputy,
            },
            cx,
        ));
    }
    if can_remove {
        r = r.child(
            icon_button(
                SharedString::from(format!("{id}-kick")),
                ICON_PERSON_REMOVE,
                p.error,
                p,
                Message::ask(
                    format!("Remove {name}?"),
                    "They won't be in this group any more.",
                    "Remove",
                    Message::RemoveGroupMember { group_id: group_id.to_string(), user_id: user_id.to_string() },
                ),
                cx,
            )
            .motion(motion),
        );
    }
    r.into_any_element()
}

/// Shows the first `preview` rows, and the rest in a block that grows open (presence + rotating
/// chevron) behind a "Show `every_row`" / "Show less" row. `row_h` is the fixed height of every row.
#[allow(clippy::too_many_arguments)]
fn expandable(
    id: SharedString,
    mut rows: Vec<AnyElement>,
    preview: usize,
    row_h: f32,
    every_row: String,
    p: &M3Palette,
    motion: Motion,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let rest = if rows.len() > preview { rows.split_off(preview) } else { Vec::new() };
    let mut out = div().w_full().flex().flex_col();
    for r in rows {
        out = out.child(r);
    }
    if rest.is_empty() {
        return out.into_any_element();
    }
    let state = window.use_keyed_state(SharedString::from(format!("{id}-state")), cx, |_, _| false);
    let expanded = *state.read(cx);
    let sample = motion::presence(
        SharedString::from(format!("{id}-presence")),
        expanded,
        motion::duration::MEDIUM2,
        window,
        cx,
    );
    if sample.should_render() {
        let full = rest.len() as f32 * row_h;
        let t = sample.progress.clamp(0.0, 1.0);
        let mut block = div()
            .w_full()
            .flex()
            .flex_col()
            .h(px(full * t))
            .overflow_hidden()
            .opacity(t);
        for r in rest {
            block = block.child(r);
        }
        out = out.child(block);
    }
    let toggle = state.clone();
    out = out.child(
        pressable(SharedString::from(format!("{id}-toggle")), p.primary)
            .radius(CARD_RADIUS)
            .motion(motion)
            .w_full()
            .h(px(48.0))
            .px(px(18.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .on_click(Rc::new(move |_, _, cx| {
                toggle.update(cx, |v, cx| {
                    *v = !*v;
                    cx.notify();
                })
            }))
            .child(
                ty::label_large(if expanded {
                    "Show less".to_string()
                } else {
                    format!("Show {every_row}")
                })
                .flex_1()
                .text_color(p.primary),
            )
            .child(svg_icon_rotated(
                ICON_EXPAND_MORE,
                22.0,
                p.primary,
                0.5 * sample.progress.clamp(0.0, 1.0),
            )),
    );
    out.into_any_element()
}
