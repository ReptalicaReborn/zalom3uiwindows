//! Message composer (`ChatScreen.kt` bottom bar) — GPUI port.
//!
//! Layout, bottom bar: filled `+` circle, the rounded field (reply preview, the emoji & stickers
//! button, multi-line text), and the filled send / mic circle in the outgoing bubble color. Above it
//! float the `@mention` / `/` quick reply suggestions and the panel drawer (attachments, contact
//! card, and emoji / stickers with an Emoji | Stickers switcher).
//!
//! Motion: the drawer grows/shrinks on the spatial spring and crossfades between panels, the reply
//! preview collapses in and out, `+` turns into an `×`, send / mic crossfade with a rotation, the
//! emoji and sticker grids rise in, and the recording dot pulses.

use std::time::Duration;

use gpui_kit::{
    div, img, px, Animation, AnimationExt as _, AnyElement, Context, Div, ImageSource, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, ObjectFit, ParentElement, SpringAnimation, StyledImage as _,
    Styled, Window,
};

use crate::models::{
    message_timer_label, ChatMessage, GroupMember, QuickReplyTemplate, StickerInfo, ThreadSummary,
};
use crate::ui::icons::{
    svg_icon, svg_icon_rotated, ICON_ADD, ICON_CLOSE, ICON_DELETE, ICON_EMOJI, ICON_MIC, ICON_PERSON,
    ICON_PHOTO, ICON_POLL, ICON_RECORD, ICON_SCHEDULE, ICON_SEARCH, ICON_SEND, ICON_STAR, ICON_STICKER,
    ICON_TIMER,
};
use crate::ui::motion::{self, Motion};
use crate::ui::pictures::{Picture, MAX_SIDE};
use crate::ui::runtime::InputOptions;
use crate::ui::theme::{elevation_shadow, Color, M3Palette};
use crate::ui::typography as ty;
use crate::ui::widgets::{self, col, hscroll_area, pressable, row, scroll_area};
use crate::ui::{ComposerPanel, Message, ZaloApp};
use crate::utils::{find_mentions, fold_for_search, format_duration_secs, now_ms, typed_token};

const QUICK_EMOJIS: [&str; 24] = [
    "😀", "😂", "🥰", "😎", "🤔", "😭", "😡", "🙏", "👍", "👎", "❤️", "🔥", "🎉", "✨", "💯",
    "🤝", "👏", "🙌", "😴", "🤯", "🥳", "😅", "👀", "☕",
];

/// Members or quick replies suggested at a time.
const MAX_SUGGESTIONS: usize = 5;

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Maximum natural height of a drawer panel (the drawer clips and scrolls beyond it).
fn panel_height(panel: ComposerPanel) -> f32 {
    match panel {
        ComposerPanel::None => 0.0,
        ComposerPanel::Attachments => 124.0,
        ComposerPanel::ContactCard => 104.0,
        ComposerPanel::Stickers => 236.0 + SWITCHER_HEIGHT,
        ComposerPanel::Emoji => 188.0 + SWITCHER_HEIGHT,
    }
}

/// Height of the Emoji | Stickers switcher at the top of that drawer (40px buttons + 8px gap).
const SWITCHER_HEIGHT: f32 = 48.0;

/// `EmojiStickerDrawer`'s connected Emoji | Stickers toggle.
fn emoji_sticker_switcher(panel: ComposerPanel, p: &M3Palette, motion: Motion, cx: &Context<ZaloApp>) -> Div {
    div().w_full().max_w(px(320.0)).pb(px(8.0)).child(widgets::connected_button_group(
        "composer-drawer-tabs",
        vec![
            (
                "Emoji".into(),
                panel == ComposerPanel::Emoji,
                Message::SetComposerPanel(ComposerPanel::Emoji),
            ),
            (
                "Stickers".into(),
                panel == ComposerPanel::Stickers,
                Message::SetComposerPanel(ComposerPanel::Stickers),
            ),
        ],
        p,
        motion,
        cx,
    ))
}

/// A fade + rise whose spring softens with `index`, so a grid's first items cascade in.
fn rise_staggered<E>(el: E, id: String, index: usize, motion: Motion) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    if index >= 12 {
        return el.into_any_element();
    }
    let base = if motion.expressive { 380.0 } else { 700.0 };
    let spring = motion::m3_spring(0.9, base / (1.0 + 0.22 * index as f32));
    el.with_spring(
        id,
        SpringAnimation::new(spring).to(1.0_f32).from(0.0_f32),
        move |el, t: f32| el.opacity(t.clamp(0.0, 1.0)).relative().top(px((1.0 - t) * 12.0)),
    )
    .into_any_element()
}

/// A sticker to click on, with a star when it is a favorite.
fn sticker_cell(
    id: &str,
    picture: Option<Picture>,
    favorite: bool,
    p: &M3Palette,
    motion: Motion,
) -> widgets::Pressable {
    let preview: AnyElement = match picture {
        Some(image) => img(ImageSource::Render(image))
            .w(px(64.0))
            .h(px(64.0))
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        None => div()
            .size(px(64.0))
            .rounded(px(12.0))
            .bg(p.surface_container_high)
            .into_any_element(),
    };
    let star = favorite.then(|| div().absolute().top(px(2.0)).right(px(2.0)).child(svg_icon(ICON_STAR, 16.0, p.tertiary)));
    pressable(id.to_string(), p.on_surface)
        .radius(12.0)
        .motion(motion)
        .p(px(4.0))
        .flex_none()
        .relative()
        .child(preview)
        .children(star)
}

/// A rounded surface floating above the composer (suggestions and drawers).
fn composer_drawer(content: impl IntoElement, bg: Color, radius: f32) -> Div {
    div().w_full().px(px(8.0)).py(px(4.0)).child(
        div()
            .w_full()
            .p(px(8.0))
            .bg(bg)
            .rounded(px(radius))
            .child(content),
    )
}

/// `AttachmentTile`: a 44px rounded square with an icon, and a label under it.
#[allow(clippy::too_many_arguments)]
fn attachment_tile(
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    bg: Color,
    fg: Color,
    msg: Message,
    p: &M3Palette,
    motion: Motion,
    cx: &Context<ZaloApp>,
) -> impl IntoElement {
    pressable(id, p.on_surface)
        .radius(20.0)
        .pressed_radius(12.0)
        .motion(motion)
        .px(px(1.0))
        .py(px(8.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .flex_1().min_w(px(0.0))
        .on_click_msg(msg, cx)
        .child(
            div()
                .size(px(44.0))
                .rounded(px(14.0))
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .child(svg_icon(icon, 22.0, fg)),
        )
        .child(ty::label_small(label).text_color(p.on_surface).max_w_full().truncate())
}

/// `ReplyPreview`: inside the composer field, a `surfaceContainerHighest` card with a primary bar.
fn reply_preview(reply: &ChatMessage, p: &M3Palette, motion: Motion, cx: &Context<ZaloApp>) -> Div {
    let who = if reply.is_self {
        "yourself".to_string()
    } else if reply.from_name.is_empty() {
        "a message".to_string()
    } else {
        reply.from_name.clone()
    };
    let body = truncate_chars(&reply.preview(), 90);
    div().w_full().px(px(8.0)).pt(px(8.0)).child(
        row()
            .w_full()
            .rounded(px(14.0))
            .overflow_hidden()
            .bg(p.surface_container_highest)
            .child(div().w(px(4.0)).h(px(44.0)).flex_none().bg(p.primary))
            .child(
                col()
                    .flex_1()
                    .min_w(px(0.0))
                    .px(px(10.0))
                    .gap(px(1.0))
                    .child(ty::label_large(format!("Replying to {who}")).text_color(p.primary).truncate())
                    .child(ty::body_small(body).text_color(p.on_surface).truncate()),
            )
            .child(
                pressable("composer-reply-cancel", p.on_surface_variant)
                    .radius(20.0)
                    .motion(motion)
                    .size(px(40.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click_msg(Message::CancelReply, cx)
                    .child(svg_icon(ICON_CLOSE, 24.0, p.on_surface_variant)),
            ),
    )
}

/// How well what is typed matches something, the best first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Match {
    Whole,
    Start,
    StartOfWord,
    Inside,
}

/// How `typed` matches `text`, whatever the case and the accents.
fn match_typed(text: &str, typed: &str) -> Option<Match> {
    let (text, typed) = (fold_for_search(text), fold_for_search(typed));
    if text == typed {
        Some(Match::Whole)
    } else if text.starts_with(&typed) {
        Some(Match::Start)
    } else if text.split_whitespace().any(|word| word.starts_with(&typed)) {
        Some(Match::StartOfWord)
    } else {
        text.contains(&typed).then_some(Match::Inside)
    }
}

/// The members to suggest once `@typed` is typed.
fn suggest_members<'a>(members: &'a [GroupMember], typed: &str) -> Vec<&'a GroupMember> {
    let mut found: Vec<_> = members.iter().filter_map(|m| Some((match_typed(&m.name, typed)?, m))).collect();
    found.sort_by_key(|(how, _)| *how);
    found.into_iter().take(MAX_SUGGESTIONS).map(|(_, m)| m).collect()
}

/// The quick replies to suggest once `/typed` is typed, and whether that is (the start of) their
/// shortcut. Those that only have it somewhere come last.
fn suggest_quick_replies<'a>(all: &'a [QuickReplyTemplate], typed: &str) -> Vec<(&'a QuickReplyTemplate, bool)> {
    let how = |t: &QuickReplyTemplate| {
        let by_shortcut = match_typed(&t.shortcut, typed).filter(|how| *how <= Match::Start);
        by_shortcut.or_else(|| match_typed(&t.shortcut, typed).or(match_typed(&t.text, typed)).map(|_| Match::Inside))
    };
    let mut found: Vec<_> = all.iter().filter_map(|t| Some((how(t)?, t))).collect();
    found.sort_by_key(|(how, _)| *how);
    found.into_iter().take(MAX_SUGGESTIONS).map(|(how, t)| (t, how != Match::Inside)).collect()
}

/// A suggestion row used by the mention and quick reply lists.
/// The one that Enter picks stands out.
fn suggestion_row(
    id: String,
    on_enter: bool,
    p: &M3Palette,
    motion: Motion,
    msg: Message,
    cx: &Context<ZaloApp>,
) -> widgets::Pressable {
    let row = pressable(id, p.on_surface);
    let row = if on_enter { row.surface(p.secondary_container) } else { row };
    row
        .radius(12.0)
        .motion(motion)
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .on_click_msg(msg, cx)
}

/// The composer for the open chat: `+` button, the rounded field (reply preview, emoji and sticker
/// buttons inside), send / mic button, and the panel drawer (attachments, stickers, emoji, contact).
pub fn view_composer(
    app: &ZaloApp,
    thread: &ThreadSummary,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let motion = app.motion();
    let key = thread.key();
    let is_group = thread.kind == "group";
    let mut stack = col().w_full().bg(p.chat.chat_bg);

    // A group where only the owner and deputies may post: say so instead of a field Zalo would refuse.
    let can_send = !is_group
        || app
            .thread_info
            .get(&key)
            .is_none_or(crate::ui::ThreadInfoState::can_send);
    if !can_send {
        return stack
            .child(
                div()
                    .w_full()
                    .px(px(16.0))
                    .py(px(16.0))
                    .flex()
                    .justify_center()
                    .child(
                        ty::body_medium("Only the group's owner and deputies can send messages here.")
                            .text_color(p.on_surface_variant),
                    ),
            )
            .into_any_element();
    }

    // Live upload progress bar driven by `upload_progress` WebSocket events.
    if let Some(up) = app.upload_progress_by_thread.get(&key) {
        let frac = if up.total > 0 {
            (up.sent as f32 / up.total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let pct = (frac * 100.0).round() as u32;
        let label = if up.total > 0 {
            format!(
                "Uploading… {} / {} ({pct}%)",
                crate::utils::format_bytes(up.sent.min(i64::MAX as u64) as i64),
                crate::utils::format_bytes(up.total.min(i64::MAX as u64) as i64)
            )
        } else {
            "Uploading…".to_string()
        };
        stack = stack.child(
            col()
                .w_full()
                .px(px(16.0))
                .pt(px(8.0))
                .pb(px(4.0))
                .gap(px(4.0))
                .child(ty::label_small(label).text_color(p.on_surface_variant))
                .child(
                    div()
                        .w_full()
                        .h(px(4.0))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(p.surface_container_highest)
                        .child(
                            div()
                                .h_full()
                                .w(gpui_kit::relative(frac))
                                .rounded_full()
                                .bg(p.primary),
                        ),
                ),
        );
    }

    let input = app.text_area(
        crate::ui::chat::COMPOSER_INPUT_ID,
        &app.composer_text,
        InputOptions::placeholder("Message").auto_grow(1, 6).submit_on_enter(),
        Message::ComposerTextChanged,
        Some(Message::ComposerSubmit),
        window,
        cx,
    );
    // What stands before the caret decides what is suggested.
    let caret = input.read(cx).cursor();
    let text = input.read(cx).value();
    let typed = text.get(..caret).unwrap_or_default();
    let open = app.suggestions_closed_for.as_deref() != Some(text.as_ref());
    let mut suggested = None;

    // `@mention` suggestions in groups.
    if let Some((at, name)) = typed_token(typed, '@').filter(|_| open && is_group) {
        let members = app.thread_info.get(&key).map(|info| info.members.as_slice()).unwrap_or_default();
        let matches = suggest_members(members, name);
        if !matches.is_empty() {
            // Enter doesn't turn someone who was picked into another one with a longer name.
            let picked = app.settings.draft_mentions.get(&key).map(Vec::as_slice).unwrap_or_default();
            let picked = find_mentions(&text, picked).iter().any(|(_, place)| place.start == at);
            let pick = |m: &GroupMember| Message::InsertMention {
                uid: m.id.clone(),
                name: m.name.clone(),
                over: at..caret,
            };
            suggested = Some(matches.first().filter(|_| !picked).map(|m| pick(m)));
            let mut list = col();
            for (n, m) in matches.into_iter().enumerate() {
                list = list.child(
                    suggestion_row(format!("mention-{}", m.id), n == 0 && !picked, p, motion, pick(m), cx)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(widgets::avatar(
                            &m.name,
                            app.person_image(&m.id),
                            &format!("user:{}", m.id),
                            false,
                            32.0,
                            app.settings.hide_avatars,
                            p,
                        ))
                        .child(
                            ty::body_large(m.name.clone())
                                .text_color(p.on_surface)
                                .min_w(px(0.0))
                                .truncate(),
                        ),
                );
            }
            stack = stack.child(motion::enter(
                composer_drawer(list, p.surface_container_high, 16.0),
                "composer-mentions",
                motion::Enter::Rise(10.0),
                motion,
            ));
        }
    }

    // `/` quick replies.
    if let Some((at, shortcut)) = typed_token(typed, '/').filter(|_| open && app.settings.quick_replies_enabled) {
        let templates = suggest_quick_replies(&app.settings.quick_replies, shortcut);
        if !templates.is_empty() {
            let pick = |t: &QuickReplyTemplate| Message::ApplyQuickReply { text: t.text.clone(), over: at..caret };
            suggested = Some(templates.first().filter(|(_, by_shortcut)| *by_shortcut).map(|(t, _)| pick(t)));
            let mut list = col();
            for (n, (tpl, by_shortcut)) in templates.into_iter().enumerate() {
                let on_enter = n == 0 && by_shortcut;
                list = list.child(
                    suggestion_row(format!("quick-reply-{}", tpl.id), on_enter, p, motion, pick(tpl), cx)
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(ty::label_large(format!("/{}", tpl.shortcut)).text_color(p.primary))
                        .child(
                            ty::body_medium(truncate_chars(&tpl.text, 80))
                                .text_color(p.on_surface_variant)
                                .truncate(),
                        ),
                );
            }
            stack = stack.child(motion::enter(
                composer_drawer(list, p.surface_container_high, 16.0),
                "composer-quick-replies",
                motion::Enter::Rise(10.0),
                motion,
            ));
        }
    }

    app.suggested.replace(suggested.map(|on_enter| (text.to_string(), on_enter)));

    // Drawer: grows and shrinks on the spatial spring; keeps the last open panel while closing.
    let last_panel = window.use_keyed_state("composer-last-panel", cx, |_, _| ComposerPanel::None);
    if app.composer_panel != ComposerPanel::None && *last_panel.read(cx) != app.composer_panel {
        last_panel.update(cx, |s, _| *s = app.composer_panel);
    }
    let shown_panel = if app.composer_panel != ComposerPanel::None {
        app.composer_panel
    } else {
        *last_panel.read(cx)
    };
    let drawer = motion::presence(
        "composer-drawer",
        app.composer_panel != ComposerPanel::None,
        motion::duration::MEDIUM2,
        window,
        cx,
    );
    if drawer.should_render() && shown_panel != ComposerPanel::None {
        let content = drawer_panel(app, thread, shown_panel, is_group, p, motion, window, cx);
        let target = if app.composer_panel == ComposerPanel::None {
            0.0
        } else {
            panel_height(shown_panel)
        };
        let panel_id = format!("composer-panel-{:?}", shown_panel);
        let faded = motion::enter(content, panel_id, motion::Enter::Fade, motion);
        let clip = div()
            .w_full()
            .overflow_hidden()
            .opacity(drawer.progress.clamp(0.0, 1.0))
            .child(faded);
        stack = stack.child(
            motion::spring_value(
                clip,
                "composer-drawer-h",
                target,
                motion.spatial(),
                |el, v| el.max_h(px(v.max(0.0))),
            )
            .into_any_element(),
        );
    }

    let outgoing = p.chat.outgoing;
    let on_outgoing = p.chat.on_outgoing;
    let has_text = !app.composer_text.trim().is_empty();
    let recording = app.recording_voice_for.is_some();

    let field: AnyElement = if recording {
        // `VoiceRecordingBar`
        let secs = ((now_ms() - app.recording_started_ms).max(0) / 1000) as u64;
        let dot = div().child(svg_icon(ICON_RECORD, 14.0, p.error)).with_animation(
            "composer-rec-pulse",
            Animation::new(Duration::from_millis(1100)).repeat(),
            |el, t| {
                let wave = 0.5 + 0.5 * (t * std::f32::consts::TAU).cos();
                el.opacity(0.35 + 0.65 * wave)
            },
        );
        row()
            .flex_1()
            .min_w(px(0.0))
            .h(px(48.0))
            .px(px(16.0))
            .gap(px(10.0))
            .rounded(px(24.0))
            .bg(p.surface_container_high)
            .child(dot)
            .child(ty::body_large(format_duration_secs(secs)).text_color(p.on_surface))
            .child(
                ty::body_medium("Recording… press send to finish")
                    .text_color(p.on_surface_variant)
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate(),
            )
            .into_any_element()
    } else {
        // Reply preview collapses in and out above the text.
        let reply_snapshot = window.use_keyed_state("composer-last-reply", cx, |_, _| None::<ChatMessage>);
        if let Some(r) = &app.reply_to {
            let changed = reply_snapshot.read(cx).as_ref().map(|s| s.id != r.id).unwrap_or(true);
            if changed {
                let r = r.clone();
                reply_snapshot.update(cx, |s, _| *s = Some(r));
            }
        }
        let reply_presence = motion::presence(
            "composer-reply",
            app.reply_to.is_some(),
            motion::duration::MEDIUM2,
            window,
            cx,
        );
        let mut pill = col()
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .rounded(px(24.0))
            .bg(p.surface_container_high);
        if !p.dark {
            // Light theme: a hairline lift so the pill separates from the chat background.
            pill = pill.shadow(elevation_shadow(p, 1));
        }
        if reply_presence.should_render() {
            let shown = app.reply_to.clone().or_else(|| reply_snapshot.read(cx).clone());
            if let Some(reply) = shown {
                let prog = reply_presence.progress.clamp(0.0, 1.0);
                pill = pill.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .max_h(px(60.0 * prog))
                        .opacity(prog)
                        .child(reply_preview(&reply, p, motion, cx)),
                );
            }
        }
        // One "Emoji & stickers" button, as on Android: it opens the drawer on Emoji (the drawer's
        // switcher goes to Stickers) and closes it from either. The selected tint is a rounded
        // background (a state layer would be clipped square).
        let drawer_open = matches!(app.composer_panel, ComposerPanel::Emoji | ComposerPanel::Stickers);
        let emoji_btn = pressable("composer-emoji-btn", p.on_surface_variant)
            .radius(24.0)
            .pressed_radius(14.0)
            .motion(motion)
            .surface(if drawer_open {
                crate::ui::theme::lerp_color(p.surface_container_high, p.on_surface, 0.10)
            } else {
                p.surface_container_high
            })
            .size(px(48.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .on_click_msg(
                Message::ToggleComposerPanel(if drawer_open {
                    app.composer_panel
                } else {
                    ComposerPanel::Emoji
                }),
                cx,
            )
            .child(svg_icon(ICON_EMOJI, 24.0, p.on_surface_variant));
        pill = pill.child(
            row()
                .w_full()
                .items_end()
                .child(emoji_btn)
                .child(widgets::bare_text_area(&input).py(px(6.0)).mr(px(16.0))),
        );
        pill.into_any_element()
    };

    // `+` button: rotates 45 degrees into an `×` while the attachments drawer is open.
    let attach_open = matches!(
        app.composer_panel,
        ComposerPanel::Attachments | ComposerPanel::ContactCard
    );
    let plus = pressable("composer-plus", on_outgoing)
        .surface(outgoing)
        .radius(24.0)
        .pressed_radius(14.0)
        .motion(motion)
        .size(px(48.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .on_click_msg(Message::ToggleComposerPanel(ComposerPanel::Attachments), cx)
        .child(motion::spring_value(
            div().flex().items_center().justify_center().size(px(26.0)),
            "composer-plus-turn",
            if attach_open { 1.0 } else { 0.0 },
            motion.fast_spatial(),
            move |el, v| el.child(svg_icon_rotated(ICON_ADD, 26.0, on_outgoing, 0.125 * v)),
        ));

    // Send / mic: crossfade with a rotation, in the outgoing bubble color.
    let send_mode = recording || has_text;
    let trailing_msg = if recording {
        Message::ToggleVoiceRecording
    } else if has_text {
        Message::SendMessage
    } else {
        Message::ToggleVoiceRecording
    };
    let trailing = pressable("composer-trailing", on_outgoing)
        .surface(outgoing)
        .radius(24.0)
        .pressed_radius(14.0)
        .motion(motion)
        .size(px(48.0))
        .flex_none()
        .on_click_msg(trailing_msg, cx)
        .child(motion::spring_value(
            div().absolute().inset_0().flex().items_center().justify_center(),
            "composer-trailing-swap",
            if send_mode { 1.0 } else { 0.0 },
            motion.fast_spatial(),
            move |el, v| {
                let v = v.clamp(-0.2, 1.2);
                let o = v.clamp(0.0, 1.0);
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(1.0 - o)
                        .child(svg_icon_rotated(ICON_MIC, 24.0, on_outgoing, 0.25 * v)),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(o)
                        .child(svg_icon_rotated(ICON_SEND, 24.0, on_outgoing, -0.25 * (1.0 - v))),
                )
            },
        ));

    // While recording, the place of `+` holds the way out: throw the recording away.
    let discard = || {
        pressable("composer-rec-discard", p.on_surface_variant)
            .surface(p.surface_container_high)
            .radius(24.0)
            .pressed_radius(14.0)
            .motion(motion)
            .size(px(48.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .on_click_msg(Message::CancelVoiceRecording, cx)
            .child(svg_icon(ICON_DELETE, 24.0, p.error))
    };

    // Nothing else tells that what is sent from here won't stay.
    if let Some(timer) = app.message_timer(&thread.thread_ref()).filter(|_| !recording) {
        let set = if app.chat_info_open { Message::Noop } else { Message::ToggleChatInfo };
        let chip = pressable("composer-timer", p.on_primary_container)
            .surface(p.primary_container)
            .radius(14.0)
            .motion(motion)
            .px(px(10.0))
            .py(px(4.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .on_click_msg(set, cx)
            .child(svg_icon(ICON_TIMER, 14.0, p.on_primary_container))
            .child(
                ty::label_small(format!("Messages disappear after {}", message_timer_label(timer)))
                    .text_color(p.on_primary_container),
            );
        // In line with the field.
        stack = stack.child(row().w_full().pl(px(64.0)).pt(px(4.0)).child(chip));
    }

    let leading = if recording { discard() } else { plus };
    let composer_row = row()
        .w_full()
        .items_end()
        .gap(px(8.0))
        .pt(px(4.0))
        .px(px(8.0))
        .pb(px(8.0))
        .child(leading)
        .child(field)
        .child(trailing);
    stack.child(composer_row).into_any_element()
}

/// The content of one drawer panel.
fn drawer_panel(
    app: &ZaloApp,
    thread: &ThreadSummary,
    panel: ComposerPanel,
    is_group: bool,
    p: &M3Palette,
    motion: Motion,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> Div {
    match panel {
        ComposerPanel::None => div(),
        ComposerPanel::Attachments => {
            let mut tiles = row().w_full().max_w(px(520.0)).gap(px(4.0)).py(px(4.0));
            tiles = tiles
                .child(attachment_tile(
                    "tile-photo",
                    ICON_PHOTO,
                    "Files",
                    p.primary_container,
                    p.on_primary_container,
                    Message::PickAttachmentFiles,
                    p,
                    motion,
                    cx,
                ))
                .child(attachment_tile(
                    "tile-contact",
                    ICON_PERSON,
                    "Contact",
                    p.secondary_container,
                    p.on_secondary_container,
                    Message::SetComposerPanel(ComposerPanel::ContactCard),
                    p,
                    motion,
                    cx,
                ))
                .child(attachment_tile(
                    "tile-sticker",
                    ICON_STICKER,
                    "Sticker",
                    p.tertiary_container,
                    p.on_tertiary_container,
                    Message::SetComposerPanel(ComposerPanel::Stickers),
                    p,
                    motion,
                    cx,
                ));
            let can_create_poll = app
                .thread_info
                .get(&thread.key())
                .is_none_or(crate::ui::ThreadInfoState::can_create_poll);
            if is_group && can_create_poll {
                tiles = tiles.child(attachment_tile(
                    "tile-poll",
                    ICON_POLL,
                    "Poll",
                    p.secondary_container,
                    p.on_secondary_container,
                    Message::OpenCreatePollModal,
                    p,
                    motion,
                    cx,
                ));
            }
            if app.settings.scheduled_enabled {
                tiles = tiles.child(attachment_tile(
                    "tile-schedule",
                    ICON_SCHEDULE,
                    "Schedule",
                    p.primary_container,
                    p.on_primary_container,
                    Message::OpenScheduleModal,
                    p,
                    motion,
                    cx,
                ));
            }
            composer_drawer(row().w_full().justify_center().child(tiles), p.surface_container_low, 18.0)
        }
        ComposerPanel::ContactCard => {
            let mut chips = hscroll_area("composer-contact-chips").gap(px(6.0));
            for f in app.friends.iter().take(24) {
                chips = chips.child(widgets::pill_chip(
                    format!("contact-chip-{}", f.id),
                    f.name.clone(),
                    false,
                    p,
                    Message::SendContactCard {
                        tref: thread.thread_ref(),
                        user_id: f.id.clone(),
                    },
                    cx,
                ));
            }
            let list = col()
                .gap(px(4.0))
                .px(px(8.0))
                .py(px(4.0))
                .child(
                    ty::title_small("Share a contact")
                        .font_weight(ty::SEMIBOLD)
                        .text_color(p.on_surface),
                )
                .child(chips);
            composer_drawer(list, p.surface_container_low, 28.0)
        }
        ComposerPanel::Stickers => {
            let input = app.text_input(
                "composer-sticker-search",
                &app.sticker_query,
                InputOptions::placeholder("Search stickers"),
                Message::StickerSearchChanged,
                Some(Message::SearchStickers),
                window,
                cx,
            );
            let mut body = col().gap(px(8.0)).p(px(4.0)).child(
                row()
                    .h(px(42.0))
                    .w_full()
                    .px(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(24.0))
                    .bg(p.surface_container_high)
                    .child(svg_icon(ICON_SEARCH, 18.0, p.on_surface_variant))
                    .child(widgets::bare_input(&input)),
            );
            let extras = app.settings.sticker_extras_enabled;
            let hint = |text: &'static str| ty::body_medium(text).p(px(4.0)).text_color(p.on_surface_variant);
            let cells = |shelf: &str, stickers: &[StickerInfo]| -> Vec<AnyElement> {
                let cell = |(i, st): (usize, &StickerInfo)| {
                    let id = format!("sticker-{shelf}-{}-{}", st.cat_id, st.id);
                    let favorite = extras && app.settings.favorite_stickers.iter().any(|f| f.id == st.id);
                    let cell = sticker_cell(&id, app.image_or_load(&st.url, MAX_SIDE), favorite, p, motion)
                        .on_click_msg(Message::SendSticker { tref: thread.thread_ref(), sticker: st.clone() }, cx);
                    let mut cell = div().flex_none().child(cell);
                    if extras {
                        cell = cell.on_mouse_down(
                            MouseButton::Right,
                            ZaloApp::on_event::<MouseDownEvent>(Message::ToggleFavoriteSticker(st.clone()), cx),
                        );
                    }
                    rise_staggered(cell, format!("in-{id}"), i, motion).into_any_element()
                };
                stickers.iter().take(24).enumerate().map(cell).collect()
            };
            let grid = |cells: Vec<AnyElement>| div().flex().flex_row().flex_wrap().gap(px(4.0)).children(cells);
            let shelf = |title: &'static str, cells: Vec<AnyElement>| {
                col().gap(px(4.0)).child(ty::label_large(title).px(px(4.0)).text_color(p.on_surface_variant)).child(grid(cells))
            };

            if !app.sticker_results.is_empty() {
                body = body.child(grid(cells("found", &app.sticker_results)));
            } else {
                body = body.child(hint("Type a word (hi, love, haha…) and press Enter."));
                if extras {
                    let (favorites, recent) = (&app.settings.favorite_stickers, &app.settings.recent_stickers);
                    if !favorites.is_empty() {
                        body = body.child(shelf("Favorites", cells("favorite", favorites)));
                    }
                    if !recent.is_empty() {
                        body = body.child(shelf("Recent", cells("recent", recent)));
                    }
                    let mut mine: Vec<AnyElement> = Vec::new();
                    for path in &app.settings.my_sticker_paths {
                        let id = format!("my-sticker-{path}");
                        let send = Message::SendMySticker { tref: thread.thread_ref(), path: path.clone() };
                        let remove = Message::RemoveMySticker(path.clone());
                        mine.push(
                            div()
                                .flex_none()
                                .child(
                                    sticker_cell(&id, app.image_or_load(path, MAX_SIDE), false, p, motion)
                                        .on_click_msg(send, cx),
                                )
                                .on_mouse_down(MouseButton::Right, ZaloApp::on_event::<MouseDownEvent>(remove, cx))
                                .into_any_element(),
                        );
                    }
                    mine.push(
                        pressable("my-sticker-add", p.on_surface)
                            .surface(p.surface_container_high)
                            .radius(12.0)
                            .motion(motion)
                            .size(px(72.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click_msg(Message::AddMyStickers, cx)
                            .child(svg_icon(ICON_ADD, 24.0, p.on_surface_variant))
                            .into_any_element(),
                    );
                    body = body
                        .child(shelf("My stickers", mine))
                        .child(hint("Right-click a sticker to star it, or one of your own to remove it."));
                }
            }
            composer_drawer(
                col().child(emoji_sticker_switcher(panel, p, motion, cx)).child(
                    scroll_area("composer-sticker-scroll")
                        .max_h(px(panel_height(panel) - 24.0 - SWITCHER_HEIGHT))
                        .child(body),
                ),
                p.surface_container_low,
                28.0,
            )
        }
        ComposerPanel::Emoji => {
            let mut grid = div().flex().flex_row().flex_wrap().gap(px(2.0));
            for (i, em) in QUICK_EMOJIS.iter().enumerate() {
                let cell = pressable(format!("emoji-{i}"), p.on_surface)
                    .radius(12.0)
                    .pressed_radius(8.0)
                    .motion(motion)
                    .size(px(44.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click_msg(Message::InsertEmoji(em.to_string()), cx)
                    .child(ty::styled(*em, 24.0, ty::REGULAR, 30.0));
                grid = grid.child(rise_staggered(cell, format!("emoji-in-{i}"), i, motion));
            }
            composer_drawer(
                col().child(emoji_sticker_switcher(panel, p, motion, cx)).child(
                    scroll_area("composer-emoji-scroll")
                        .max_h(px(panel_height(panel) - 24.0 - SWITCHER_HEIGHT))
                        .child(grid),
                ),
                p.surface_container_low,
                28.0,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_member_whose_name_is_typed_comes_first() {
        let members: Vec<_> = ["Linh Trần", "Nguyễn Văn An", "An Bình", "An", "Hoa"]
            .into_iter()
            .map(|name| GroupMember { id: name.to_string(), name: name.to_string() })
            .collect();
        let found = |typed: &str| -> Vec<&str> {
            suggest_members(&members, typed).into_iter().map(|m| m.name.as_str()).collect()
        };
        assert_eq!(found("an"), ["An", "An Bình", "Nguyễn Văn An", "Linh Trần"]);
        assert_eq!(found("Trân"), ["Linh Trần"]);
        assert_eq!(found("").len(), 5);
        assert!(found("minh").is_empty());
    }

    #[test]
    fn quick_replies_are_found_by_shortcut_first_and_then_by_text() {
        let reply = |shortcut: &str, text: &str| QuickReplyTemplate {
            id: shortcut.to_string(),
            shortcut: shortcut.to_string(),
            text: text.to_string(),
        };
        let all = [
            reply("bank", "Địa chỉ ngân hàng"),
            reply("home", "Nhà ở phố Huế"),
            reply("diachi", "12 phố Huế"),
            reply("dia", "Đĩa nhạc"),
        ];
        let found = |wanted: &str| -> Vec<(&str, bool)> {
            suggest_quick_replies(&all, wanted).into_iter().map(|(t, by)| (t.shortcut.as_str(), by)).collect()
        };
        assert_eq!(found("dia"), [("dia", true), ("diachi", true), ("bank", false)]);
        assert_eq!(found("Địa"), found("dia"));
        assert_eq!(found("hue"), [("home", false), ("diachi", false)]);
        assert_eq!(found(""), [("bank", true), ("home", true), ("diachi", true), ("dia", true)]);
        assert_eq!(found("x"), []);
    }
}
