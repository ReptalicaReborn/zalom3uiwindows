//! Chat list pane, matching `ThreadListScreen.kt` on Android:
//! - `MediumFlexibleTopAppBar`: own avatar (opens Settings), Contacts with a request badge, Search, and an
//!   overflow menu (Mark all read, Join group by link, Saved messages, History sync, Settings).
//! - `SearchTopBar` while searching (`Ctrl+K`): back arrow and a 44px pill field, with Chats / Contacts /
//!   Messages hits (diacritic-folded matching, highlighted message snippets).
//! - Error-container status card, connected `All / Unread · N / Groups` toggle bar and label filter chips.
//! - Compact `ConversationRow`s (46px avatar, bold unread names, primary times, `Draft:`/typing
//!   lines, delivery checks, `@` and unread badges); the open chat is a rounded `surfaceContainerHighest`
//!   card that fades in on a spring.
//! - Right-click a chat for the Android long-press bottom sheet (Pin, Mute, VIP, Read/Unread, Hide, Delete…).
//! - "Message requests (N)" and "Hidden chats (N)" rows that switch the list, as on Android.
//! - The compose action stays in the header so it never obscures a chat.
//!
//! The rows are virtualized with GPUI's `list`; everything (banner, filters, headers, rows) is a list
//! item so the whole pane scrolls like the Compose `LazyColumn`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    div, list, px, AnimationExt as _, AnyElement, Context, Div, Entity, HighlightStyle,
    InteractiveElement as _, IntoElement, ListAlignment, ListState, MouseButton, MouseDownEvent,
    ParentElement as _, Radians, SharedString, SpringAnimation, Styled as _, StyledText, Svg,
    Transformation, Window,
};

use crate::models::{ConcealedChats, DeliveryState, ThreadSummary};
use crate::ui::icons::{
    delivery_icon_svg, svg_icon, svg_raw, ICON_BACK, ICON_CAMPAIGN,
    ICON_CHAT, ICON_CHEVRON_RIGHT, ICON_CLOSE, ICON_DELETE, ICON_DRAFTS, ICON_EDIT, ICON_EYE_OFF,
    ICON_MARK_UNREAD, ICON_MORE_VERT, ICON_MUTE, ICON_PEOPLE, ICON_PIN, ICON_PIN_OUTLINED,
    ICON_SEARCH, ICON_STAR, ICON_UNMUTE, ICON_UPGRADE, ICON_VISIBILITY, ICON_WIFI_OFF,
};
use crate::ui::motion::{self, Motion};
use crate::ui::runtime::InputOptions;
use crate::ui::theme::M3Palette;
use crate::ui::typography::{self as ty, BOLD, MEDIUM, SEMIBOLD};
use crate::ui::widgets::{
    avatar, bare_input, bottom_sheet, button, col, connected_button_group, count_badge, divider,
    dropdown_menu, empty_state, fab, filter_chip, hscroll_area, icon_button, pressable, row,
    loading_indicator, section_header, sheet_action_row, spacer, ButtonKind,
};
use crate::ui::{ContactsTab, Message, ThreadFilter, ZaloApp};
use crate::utils::{fold_for_search, format_thread_time, now_ms};

/// Widget id of the search field, focused when search opens.
pub const GLOBAL_SEARCH_INPUT_ID: &str = "global-search";

/// Width of the chat list beside the open chat: about a third of the window, like `listPaneWidth` on tablets.
pub fn list_pane_width(window_width: f32) -> f32 {
    (window_width * 0.30).clamp(300.0, 380.0)
}

// ============================================================================
// List model
// ============================================================================

#[derive(Clone, Copy, PartialEq)]
enum BannerKind {
    Disconnected,
    Paused,
    /// The chats that the user hid in Zalo are among the others.
    HiddenChatsShown,
}

#[derive(Clone, Copy, PartialEq)]
enum SwitchKind {
    Requests,
    Hidden,
}

/// One entry of the virtualized list. Thread / contact / hit entries hold indices into the app
/// vectors (valid for the list revision that built them).
#[derive(Clone)]
enum Item {
    Banner(BannerKind),
    Filters { unread_chats: usize },
    Labels,
    Switch { kind: SwitchKind, label: String, hint: &'static str, expanded: bool },
    Header(&'static str),
    Thread(usize),
    /// One of `concealed_threads`.
    Concealed(usize),
    /// Which chats may be listed isn't known yet.
    Loading,
    Contact(usize),
    Hit(usize),
    Empty { title: &'static str, subtitle: &'static str, action: Option<(&'static str, Message)> },
    NoResults(String),
    Footer,
}

/// Remembers when each animated element first appeared so a scroll back doesn't replay its entrance.
#[derive(Clone, Default)]
struct Seen(Rc<RefCell<HashMap<String, Instant>>>);

/// How long an entrance keeps being driven after the element first showed (springs need to settle).
const FRESH: Duration = Duration::from_millis(1500);

impl Seen {
    fn fresh(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut map = self.0.borrow_mut();
        if let Some(t) = map.get(key) {
            return now.duration_since(*t) < FRESH;
        }
        if map.len() > 3000 {
            map.retain(|_, t| now.duration_since(*t) < FRESH);
        }
        map.insert(key.to_string(), now);
        true
    }
}

/// Per-frame render context shared by every list item.
struct Env {
    p: M3Palette,
    motion: Motion,
    now: i64,
    seen: Seen,
    items: Rc<Vec<Item>>,
    q_folded: Rc<String>,
}

/// Whether a chat is a message request: a stranger's, that the user neither answered nor pinned.
/// While the friends aren't known, nobody is taken for a stranger.
pub(super) fn is_request_thread(app: &ZaloApp, t: &ThreadSummary, key: &str, friend_ids: &HashSet<&str>) -> bool {
    app.settings.message_requests_enabled
        && t.kind == "user"
        && !t.is_official_account
        && !t.pinned
        && !t.last_message.as_ref().is_some_and(|m| m.is_self)
        && app.status.own_id.as_deref() != Some(t.id.as_str())
        && !friend_ids.is_empty()
        && !friend_ids.contains(t.id.as_str())
        && !app.settings.moved_to_main.contains(key)
}

fn build_chat_items(app: &ZaloApp) -> Vec<Item> {
    let mut items = Vec::new();
    if app.status.state == "disconnected" {
        items.push(Item::Banner(BannerKind::Disconnected));
    } else if app.status.is_paused() {
        items.push(Item::Banner(BannerKind::Paused));
    }
    match app.concealed {
        ConcealedChats::Unknown => {
            items.push(Item::Loading);
            return items;
        }
        ConcealedChats::Unavailable if !app.settings.hidden_chats_notice_read => {
            items.push(Item::Banner(BannerKind::HiddenChatsShown));
        }
        _ => {}
    }

    let friend_ids: HashSet<&str> = app.friends.iter().map(|f| f.id.as_str()).collect();
    let active_label = app
        .active_label_id
        .and_then(|id| app.labels.iter().find(|l| l.id == id));
    let matches_filters = |t: &ThreadSummary| -> bool {
        match app.filter {
            ThreadFilter::All => {}
            ThreadFilter::Unread => {
                if t.unread <= 0 {
                    return false;
                }
            }
            ThreadFilter::Groups => {
                if t.kind != "group" {
                    return false;
                }
            }
        }
        active_label.is_none_or(|lbl| lbl.has_thread(&t.kind, &t.id))
    };

    let mut pinned = Vec::new();
    let mut main_threads = Vec::new();
    let mut hidden_threads = Vec::new();
    let mut request_threads = Vec::new();
    let mut unread_chats = 0usize;
    let mut conversations = 0usize;
    for (idx, t) in app.threads.iter().enumerate() {
        let key = t.key();
        // Like Android, the list shows conversations; contacts never messaged are under search.
        let has_draft = app
            .settings
            .drafts
            .get(&key)
            .is_some_and(|d| !d.trim().is_empty());
        if t.last_message.is_none() && !t.pinned && t.unread <= 0 && !has_draft {
            continue;
        }
        conversations += 1;
        let is_hidden = app.settings.hidden_chats.contains(&key)
            || (app.settings.hide_official_accounts && t.is_official_account);
        let is_request = !is_hidden && is_request_thread(app, t, &key, &friend_ids);
        if !is_hidden && !is_request && t.unread > 0 {
            unread_chats += 1;
        }
        if !matches_filters(t) {
            continue;
        }
        if is_hidden {
            hidden_threads.push(idx);
        } else if is_request {
            request_threads.push(idx);
        } else if t.pinned {
            pinned.push(idx);
        } else {
            main_threads.push(idx);
        }
    }

    if conversations > 0 {
        items.push(Item::Filters { unread_chats });
    }
    if app.settings.labels_enabled && !app.labels.is_empty() {
        items.push(Item::Labels);
    }

    // Android switches the whole list to requests or hidden chats, with a row on top to go back.
    if app.requests_expanded && !request_threads.is_empty() {
        items.push(Item::Switch {
            kind: SwitchKind::Requests,
            label: format!("Message requests ({})", request_threads.len()),
            hint: "Back to all chats",
            expanded: true,
        });
        items.extend(request_threads.into_iter().map(Item::Thread));
        items.push(Item::Footer);
        return items;
    }
    if app.hidden_expanded && !hidden_threads.is_empty() {
        items.push(Item::Switch {
            kind: SwitchKind::Hidden,
            label: format!("Hidden chats ({})", hidden_threads.len()),
            hint: "Back to all chats",
            expanded: true,
        });
        items.extend(hidden_threads.into_iter().map(Item::Thread));
        items.push(Item::Footer);
        return items;
    }

    if !request_threads.is_empty() {
        items.push(Item::Switch {
            kind: SwitchKind::Requests,
            label: format!("Message requests ({})", request_threads.len()),
            hint: "People who are not your friends",
            expanded: false,
        });
    }

    if conversations == 0 {
        items.push(Item::Empty {
            title: "No chats yet",
            subtitle: "New messages appear here. Click the pencil to write to a friend or group.",
            action: None,
        });
    } else if pinned.is_empty() && main_threads.is_empty() {
        let in_label = active_label.is_some() && app.filter == ThreadFilter::All;
        let (title, subtitle) = if in_label {
            ("No chats with this label", "Chats you add to this label appear here.")
        } else {
            match app.filter {
                ThreadFilter::Unread => ("All caught up", "No unread conversations right now."),
                ThreadFilter::Groups => (
                    "No group chats",
                    "Group conversations you join or create appear here.",
                ),
                ThreadFilter::All => (
                    "No chats yet",
                    "New messages appear here. Click the pencil to write to a friend or group.",
                ),
            }
        };
        let action = if in_label {
            Some(("View all chats", Message::SelectLabelFilter(None)))
        } else if app.filter != ThreadFilter::All {
            Some(("View all chats", Message::SetThreadFilter(ThreadFilter::All)))
        } else {
            None
        };
        items.push(Item::Empty { title, subtitle, action });
    } else {
        if !pinned.is_empty() {
            items.push(Item::Header("Pinned"));
            items.extend(pinned.into_iter().map(Item::Thread));
            if !main_threads.is_empty() {
                items.push(Item::Header("Chats"));
            }
        }
        items.extend(main_threads.into_iter().map(Item::Thread));
    }

    if !hidden_threads.is_empty() {
        items.push(Item::Switch {
            kind: SwitchKind::Hidden,
            label: format!("Hidden chats ({})", hidden_threads.len()),
            hint: "Official accounts and chats you hid",
            expanded: false,
        });
    }
    items.push(Item::Footer);
    items
}

fn build_search_items(app: &ZaloApp, q_folded: &str) -> Vec<Item> {
    let mut items = Vec::new();
    if app.hidden_chats_listed() && !app.concealed_threads.is_empty() {
        items.push(Item::Header("Hidden chats"));
        items.extend((0..app.concealed_threads.len()).map(Item::Concealed));
        items.push(Item::Footer);
        return items;
    }
    let chat_hits: Vec<usize> = app
        .threads
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            fold_for_search(&t.name).contains(q_folded)
                || app
                    .settings
                    .chat_notes
                    .get(&t.key())
                    .is_some_and(|n| fold_for_search(n).contains(q_folded))
        })
        .map(|(i, _)| i)
        .collect();
    let contact_hits: Vec<usize> = app
        .friends
        .iter()
        .enumerate()
        .filter(|(_, f)| fold_for_search(&f.name).contains(q_folded))
        .map(|(i, _)| i)
        .take(100)
        .collect();

    if chat_hits.is_empty() && contact_hits.is_empty() && app.search_hits.is_empty() {
        items.push(Item::NoResults(app.search_query.trim().to_string()));
        return items;
    }
    if !chat_hits.is_empty() {
        items.push(Item::Header("Chats"));
        items.extend(chat_hits.into_iter().map(Item::Thread));
    }
    if !contact_hits.is_empty() {
        items.push(Item::Header("Contacts"));
        items.extend(contact_hits.into_iter().map(Item::Contact));
    }
    if !app.search_hits.is_empty() {
        items.push(Item::Header("Messages"));
        items.extend((0..app.search_hits.len()).map(Item::Hit));
    }
    items.push(Item::Footer);
    items
}

// ============================================================================
// The pane
// ============================================================================

#[derive(Clone, Copy, PartialEq)]
pub(super) struct ListKey {
    revision: u64,
    filter: ThreadFilter,
    label: Option<i64>,
    hidden: bool,
    requests: bool,
    search_open: bool,
    disconnected: bool,
    paused: bool,
}

pub(super) type ItemsCache = super::Memo<ListKey, ThreadListItems>;

#[derive(Clone)]
pub(super) struct ThreadListItems {
    items: Rc<Vec<Item>>,
    q_folded: Rc<String>,
}

/// The chat list pane. `narrow`: the list fills the window (single-pane layout).
pub fn view_thread_list(
    app: &ZaloApp,
    p: &M3Palette,
    narrow: bool,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let _ = narrow;
    let p = *p;
    let motion = app.motion();
    let now = now_ms();

    // ---- body items -------------------------------------------------------------------------
    let list_key = ListKey {
        revision: app.thread_list_rev,
        filter: app.filter,
        label: app.active_label_id,
        hidden: app.hidden_expanded,
        requests: app.requests_expanded,
        search_open: app.search_open,
        disconnected: app.status.state == "disconnected",
        paused: app.status.is_paused(),
    };
    let ThreadListItems { items, q_folded } = app.thread_items.get(list_key, || {
        let q_folded = fold_for_search(app.search_query.trim());
        let items = if app.search_open && !q_folded.is_empty() {
            build_search_items(app, &q_folded)
        } else {
            build_chat_items(app)
        };
        ThreadListItems {
            items: Rc::new(items),
            q_folded: Rc::new(q_folded),
        }
    });
    let searching = app.search_open && !q_folded.is_empty();

    let seen_state: Entity<Seen> = window.use_keyed_state("thread-list-seen", cx, |_, _| Seen::default());
    let seen = seen_state.read(cx).clone();

    let list_state: Entity<ListState> = window.use_keyed_state("thread-list-state", cx, |_, _| {
        ListState::new(0, ListAlignment::Top, px(480.0))
    });
    let list_state = list_state.read(cx).clone();
    let sig_state: Entity<(usize, u64)> =
        window.use_keyed_state("thread-list-sig", cx, |_, _| (0usize, u64::MAX));
    let (old_count, old_mode) = *sig_state.read(cx);
    let mode = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        searching.hash(&mut h);
        std::mem::discriminant(&app.filter).hash(&mut h);
        app.active_label_id.hash(&mut h);
        app.requests_expanded.hash(&mut h);
        app.hidden_expanded.hash(&mut h);
        h.finish()
    };
    if mode != old_mode {
        // A different list: start at the top.
        list_state.reset(items.len());
        sig_state.update(cx, |s, _| *s = (items.len(), mode));
    } else if items.len() != old_count {
        list_state.splice(0..old_count, items.len());
        sig_state.update(cx, |s, _| *s = (items.len(), mode));
    }

    let env = Rc::new(Env {
        p,
        motion,
        now,
        seen,
        items,
        q_folded,
    });
    let render_item = cx.processor(move |app: &mut ZaloApp, ix: usize, window, cx| {
        render_item(app, &env, ix, window, cx)
    });
    let body = list(list_state, render_item).size_full();

    // ---- header ----------------------------------------------------------------------------
    let search = motion::presence("tl-search", app.search_open, motion::duration::MEDIUM2, window, cx);
    let t = search.progress.clamp(0.0, 1.0);
    let mut header = div()
        .w_full()
        .flex_none()
        .h(px(56.0 + 8.0 * t))
        .overflow_hidden()
        .relative();
    if t < 1.0 {
        header = header.child(
            div()
                .w_full()
                .opacity(1.0 - t)
                .relative()
                .top(px(-10.0 * t))
                .child(medium_top_bar(app, &p, cx)),
        );
    }
    if search.should_render() && t > 0.0 {
        let bar = search_top_bar(app, &p, window, cx);
        header = header.child(
            div()
                .id("tl-search-layer")
                .occlude()
                .absolute()
                .left_0()
                .right_0()
                .top(px((1.0 - t) * 14.0))
                .opacity(t)
                .child(bar),
        );
    }

    // ---- layers ----------------------------------------------------------------------------
    let mut pane = div()
        .size_full()
        .relative()
        .bg(p.background)
        .child(
            col()
                .size_full()
                .child(header)
                .child(div().flex_1().min_h(px(0.0)).w_full().child(body)),
        );

    // Overflow menu (animates out).
    let menu = motion::presence(
        "tl-menu",
        app.list_menu_open && !app.search_open,
        motion::duration::SHORT4,
        window,
        cx,
    );
    if menu.should_render() {
        let unread_chats = app.threads.iter().filter(|t| t.unread > 0).count();
        let mut menu_items: Vec<(SharedString, bool, Message)> = vec![
            ("Mark all read".into(), unread_chats > 0, Message::MarkAllRead),
            (
                "Join group by link".into(),
                true,
                Message::OpenContacts(ContactsTab::JoinLink),
            ),
        ];
        if app.settings.saved_messages_enabled {
            menu_items.push(("Saved messages".into(), true, Message::OpenSavedMessages));
        }
        menu_items.push(("History sync".into(), true, Message::OpenHistorySyncModal));
        menu_items.push(("Settings".into(), true, Message::OpenSettings(true)));
        pane = pane.child(dropdown_menu(
            "tl-menu",
            menu_items,
            52.0,
            &p,
            menu.progress,
            Message::ToggleListMenu,
            cx,
        ));
    }

    // Thread actions sheet; the last opened key is kept so it can slide out after the state clears.
    let last_key: Entity<Option<String>> =
        window.use_keyed_state("tl-sheet-key", cx, |_, _| None::<String>);
    if let Some(k) = app.thread_menu_open.as_ref() {
        if last_key.read(cx).as_ref() != Some(k) {
            let k = k.clone();
            last_key.update(cx, |s, _| *s = Some(k));
        }
    }
    let sheet = motion::presence(
        "tl-sheet",
        app.thread_menu_open.is_some(),
        motion::duration::MEDIUM2,
        window,
        cx,
    );
    if sheet.should_render() {
        let key = app.thread_menu_open.clone().or_else(|| last_key.read(cx).clone());
        let thread = key.as_deref().and_then(|k| k.split_once(':')).and_then(|(kind, id)| app.thread(kind, id));
        if let Some(thread) = thread {
            pane = pane.child(thread_actions_sheet(app, thread, &p, sheet.progress, cx));
        }
    }

    pane.into_any_element()
}

// ============================================================================
// Header
// ============================================================================

/// `MediumFlexibleTopAppBar` (expanded): a 64px action row, then the headline title.
fn medium_top_bar(app: &ZaloApp, p: &M3Palette, cx: &mut Context<ZaloApp>) -> Div {
    let own_name = app.status.own_name.as_deref().unwrap_or("Me");
    let own_avatar = app.status.own_avatar.as_deref().and_then(|u| app.avatar_image(u));
    let own_key = app.status.own_id.clone().unwrap_or_else(|| "me".to_string());
    let motion = app.motion();

    let avatar_btn = pressable("tl-own-avatar", p.on_surface_variant)
        .radius(20.0)
        .size(px(40.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .motion(motion)
        .on_click_msg(Message::OpenSettings(true), cx)
        .child(avatar(own_name, own_avatar, &own_key, false, 32.0, app.settings.hide_avatars, p));

    // Contacts with a `BadgedBox` for waiting friend requests.
    let pending = app.friend_requests.len();
    let mut contacts = pressable("tl-contacts", p.on_surface_variant)
        .radius(20.0)
        .size(px(40.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .motion(motion)
        .on_click_msg(Message::OpenContacts(if pending > 0 {
            ContactsTab::Received
        } else {
            ContactsTab::FindPhone
        }), cx)
        .child(svg_icon(ICON_PEOPLE, 24.0, p.on_surface_variant));
    if pending > 0 {
        let label = if pending > 99 { "99+".to_string() } else { pending.to_string() };
        contacts = contacts.child(
            div()
                .absolute()
                .top(px(3.0))
                .right(px(2.0))
                .h(px(16.0))
                .min_w(px(16.0))
                .px(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(p.error)
                .child(ty::label_small(label).text_color(p.on_error)),
        );
    }

    let more = pressable("tl-more", p.on_surface_variant)
        .radius(20.0)
        .size(px(40.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .selected(app.list_menu_open)
        .motion(motion)
        .on_click_msg(Message::ToggleListMenu, cx)
        .child(svg_icon(ICON_MORE_VERT, 24.0, p.on_surface_variant));

    // A downloaded update waits for a restart: offer it right in the header.
    let update_btn = match &app.update_state {
        crate::backend::updater::UpdateState::ReadyToInstall { update, .. }
            if update.installs_automatically() =>
        {
            Some(
                pressable("tl-update", p.on_primary_container)
                    .radius(20.0)
                    .size(px(40.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(p.primary_container)
                    .motion(motion)
                    .on_click_msg(Message::LaunchUpdate, cx)
                    .child(svg_icon(ICON_UPGRADE, 22.0, p.on_primary_container)),
            )
        }
        _ => None,
    };

    let action_row = row()
        .w_full()
        .h(px(56.0))
        .px(px(8.0))
        .gap(px(4.0))
        .child(avatar_btn)
        .child(spacer())
        .children(update_btn)
        .child(fab("tl-compose", ICON_EDIT, p, Message::OpenContacts(ContactsTab::Friends), cx)
            .size(px(40.0)).radius(14.0).motion(motion))
        .child(contacts)
        .child(icon_button(
            "tl-search",
            ICON_SEARCH,
            // Red, as in Zalo, when something new is in a hidden chat: typing the PIN there shows it.
            if app.concealed_threads.iter().any(|t| t.unread > 0) && app.concealed != ConcealedChats::Unknown {
                p.error
            } else {
                p.on_surface_variant
            },
            p,
            Message::ToggleGlobalSearch,
            cx,
        ))
        .child(more);

    col().w_full().child(action_row)
}

/// `SearchTopBar`: back arrow and a 44px pill field in `surfaceContainerHigh`.
fn search_top_bar(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> Div {
    let input = app.text_input(
        GLOBAL_SEARCH_INPUT_ID,
        &app.search_query,
        InputOptions::placeholder("Search"),
        Message::GlobalSearchChanged,
        None,
        window,
        cx,
    );
    let mut pill = row()
        .flex_1()
        .min_w(px(0.0))
        .h(px(44.0))
        .pl(px(16.0))
        .pr(px(2.0))
        .rounded_full()
        .bg(p.surface_container_high)
        .child(div().flex_1().min_w(px(0.0)).text_size(px(15.5)).child(bare_input(&input)));
    if !app.search_query.is_empty() {
        pill = pill.child(icon_button(
            "tl-search-clear",
            ICON_CLOSE,
            p.on_surface_variant,
            p,
            Message::GlobalSearchChanged(String::new()),
            cx,
        ));
    }
    row()
        .w_full()
        .h(px(64.0))
        .pl(px(4.0))
        .pr(px(12.0))
        .gap(px(4.0))
        .child(icon_button(
            "tl-search-back",
            ICON_BACK,
            p.on_surface,
            p,
            Message::ToggleGlobalSearch,
            cx,
        ))
        .child(pill)
}

// ============================================================================
// List items
// ============================================================================

fn render_item(
    app: &ZaloApp,
    env: &Env,
    ix: usize,
    _window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let p = &env.p;
    let Some(item) = env.items.get(ix) else {
        return div().into_any_element();
    };
    match item {
        Item::Banner(kind) => match kind {
            BannerKind::Disconnected => status_banner(
                ICON_WIFI_OFF,
                "Can't reach Zalo. Reconnecting…",
                "Reconnect",
                Message::RetryConnection,
                p.error_container,
                p.on_error_container,
                p,
                cx,
            ),
            BannerKind::Paused => status_banner(
                ICON_WIFI_OFF,
                "Listener paused. New messages won't arrive.",
                "Resume",
                Message::ResumeListener,
                p.surface_container_high,
                p.on_surface,
                p,
                cx,
            ),
            BannerKind::HiddenChatsShown => status_banner(
                ICON_VISIBILITY,
                if app.settings.server.on_device {
                    "Zalo didn't say which chats you hid, so they may show up here."
                } else {
                    "With a remote server, chats you hid in Zalo show up here."
                },
                "Got it",
                Message::DismissHiddenChatsNotice,
                p.surface_container_high,
                p.on_surface,
                p,
                cx,
            ),
        },
        Item::Filters { unread_chats } => filters_row(app, env, *unread_chats, cx),
        Item::Labels => labels_row(app, p, cx),
        Item::Switch { kind, label, hint, expanded } => {
            switch_row(env, *kind, label.clone(), hint, *expanded, cx)
        }
        Item::Header(title) => section_header(*title, p).into_any_element(),
        Item::Thread(idx) => match app.threads.get(*idx) {
            Some(t) => thread_row(app, env, t, ix, cx),
            None => div().into_any_element(),
        },
        Item::Concealed(idx) => match app.concealed_threads.get(*idx) {
            Some(t) => thread_row(app, env, t, ix, cx),
            None => div().into_any_element(),
        },
        Item::Loading => div()
            .w_full()
            .py(px(48.0))
            .flex()
            .justify_center()
            .child(loading_indicator("tl-loading", 48.0, p))
            .into_any_element(),
        Item::Contact(idx) => match app.friends.get(*idx) {
            Some(f) => contact_row(app, env, f.id.clone(), f.name.clone(), f.avatar.clone(), cx),
            None => div().into_any_element(),
        },
        Item::Hit(idx) => match app.search_hits.get(*idx) {
            Some(hit) => hit_row(app, env, hit, *idx, cx),
            None => div().into_any_element(),
        },
        Item::Empty { title, subtitle, action } => empty_state(
            ICON_CHAT,
            *title,
            *subtitle,
            action.as_ref().map(|(l, m)| (SharedString::from(*l), m.clone())),
            p,
            cx,
        )
        .into_any_element(),
        Item::NoResults(q) => div()
            .p(px(24.0))
            .child(ty::body_large(format!("No results for “{q}”")).text_color(p.on_surface_variant))
            .into_any_element(),
        Item::Footer => div().h(px(12.0)).w_full().into_any_element(),
    }
}

/// `StatusBanner`: a tinted card with an icon, text and a text button.
#[allow(clippy::too_many_arguments)]
fn status_banner(
    icon: &'static str,
    label: &'static str,
    action: &'static str,
    message: Message,
    bg: crate::ui::theme::Color,
    fg: crate::ui::theme::Color,
    p: &M3Palette,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    div()
        .w_full()
        .px(px(16.0))
        .py(px(8.0))
        .child(
            row()
                .w_full()
                .gap(px(12.0))
                .pl(px(16.0))
                .pr(px(8.0))
                .py(px(8.0))
                .rounded(px(12.0))
                .bg(bg)
                .child(svg_icon(icon, 20.0, fg))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(ty::body_medium(label).text_color(fg)),
                )
                .child(button("tl-banner-action", action, ButtonKind::Text, p, message, cx)),
        )
        .into_any_element()
}

/// Connected `All / Unread · N / Groups` group.
fn filters_row(app: &ZaloApp, env: &Env, unread_chats: usize, cx: &mut Context<ZaloApp>) -> AnyElement {
    let unread_label = if unread_chats > 0 {
        format!("Unread · {unread_chats}")
    } else {
        "Unread".to_string()
    };
    div()
        .w_full()
        .px(px(16.0))
        .pt(px(2.0)).pb(px(8.0))
        .child(connected_button_group(
            "tl-filter",
            vec![
                (
                    "All".into(),
                    app.filter == ThreadFilter::All,
                    Message::SetThreadFilter(ThreadFilter::All),
                ),
                (
                    unread_label.into(),
                    app.filter == ThreadFilter::Unread,
                    Message::SetThreadFilter(ThreadFilter::Unread),
                ),
                (
                    "Groups".into(),
                    app.filter == ThreadFilter::Groups,
                    Message::SetThreadFilter(ThreadFilter::Groups),
                ),
            ],
            &env.p,
            env.motion,
            cx,
        ))
        .into_any_element()
}

/// Zalo label filter chips.
fn labels_row(app: &ZaloApp, p: &M3Palette, cx: &mut Context<ZaloApp>) -> AnyElement {
    let mut chips = hscroll_area("tl-labels").w_full().gap(px(8.0)).px(px(16.0)).pb(px(4.0));
    chips = chips.child(filter_chip(
        "tl-label-all",
        "All",
        app.active_label_id.is_none(),
        p,
        Message::SelectLabelFilter(None),
        cx,
    ));
    for lbl in &app.labels {
        let selected = app.active_label_id == Some(lbl.id);
        let label = if lbl.emoji.trim().is_empty() {
            lbl.text.clone()
        } else {
            format!("{} {}", lbl.emoji, lbl.text)
        };
        chips = chips.child(filter_chip(
            SharedString::from(format!("tl-label-{}", lbl.id)),
            label,
            selected,
            p,
            Message::SelectLabelFilter(if selected { None } else { Some(lbl.id) }),
            cx,
        ));
    }
    chips.into_any_element()
}

/// `OfficialAccountsRow`: icon, a `bodyLarge` line and a `bodySmall` hint; switches the list.
fn switch_row(
    env: &Env,
    kind: SwitchKind,
    label: String,
    hint: &'static str,
    expanded: bool,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let p = &env.p;
    let (id, message) = match kind {
        SwitchKind::Requests => ("tl-switch-requests", Message::ToggleRequestsSection),
        SwitchKind::Hidden => ("tl-switch-hidden", Message::ToggleHiddenSection),
    };
    let chevron = motion::spring_value(
        svg_icon(ICON_CHEVRON_RIGHT, 24.0, p.on_surface_variant),
        SharedString::from(format!("{id}-chevron")),
        if expanded { 0.25 } else { 0.0 },
        env.motion.fast_spatial(),
        |s: Svg, v: f32| s.with_transformation(Transformation::rotate(Radians(v * std::f32::consts::TAU))),
    );
    pressable(id, p.on_surface)
        .w_full()
        .px(px(20.0))
        .py(px(14.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.0))
        .motion(env.motion)
        .on_click_msg(message, cx)
        .child(svg_icon(ICON_CAMPAIGN, 24.0, p.on_surface_variant))
        .child(
            col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(1.0))
                .child(ty::body_large(label).text_color(p.on_surface))
                .child(ty::body_small(hint).text_color(p.on_surface_variant)),
        )
        .child(chevron)
        .into_any_element()
}

fn display_name(app: &ZaloApp, thread: &ThreadSummary) -> String {
    let name = if thread.name.is_empty() { &thread.id } else { &thread.name };
    shown_name(app, &thread.kind, name)
}

/// The name of a chat, unless names are hidden.
fn shown_name(app: &ZaloApp, kind: &str, name: &str) -> String {
    match kind {
        _ if !app.settings.hide_names => name.to_string(),
        "group" => "Group chat".to_string(),
        _ => "Contact".to_string(),
    }
}

/// One chat (`ConversationRow`). Right-click opens the actions sheet (long-press on Android).
fn thread_row(
    app: &ZaloApp,
    env: &Env,
    thread: &ThreadSummary,
    ix: usize,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let p = &env.p;
    let now = env.now;
    let key = thread.key();
    let selected = app.active_thread.as_ref().is_some_and(|a| a.kind == thread.kind && a.id == thread.id);
    let is_group = thread.kind == "group";
    let unread = thread.unread > 0;
    let row_bg = if selected { p.secondary_container } else { p.background };

    let typing = app
        .typing_by_thread
        .get(&key)
        .filter(|(_, ts)| now - *ts < 6_000);
    let draft = app
        .settings
        .drafts
        .get(&key)
        .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|d| !d.is_empty());

    // Top line: name (+ muted bell) … delivery checks, time, VIP star, pin.
    let mut top_line = row().w_full().gap(px(4.0)).child(
        ty::styled(display_name(app, thread), 15.0, MEDIUM, 21.0)
            .font_weight(if unread { BOLD } else { MEDIUM })
            .text_color(p.on_surface)
            .min_w(px(0.0))
            .truncate(),
    );
    if thread.is_muted() {
        top_line = top_line.child(svg_icon(ICON_MUTE, 16.0, p.on_surface_variant).flex_none());
    }
    top_line = top_line.child(spacer().min_w(px(0.0)));
    if let Some(last) = &thread.last_message {
        if typing.is_none() {
            if let Some(deliv) = DeliveryState::for_message(last) {
                let w = if deliv == DeliveryState::Sent { 12.0 } else { 18.0 };
                top_line = top_line.child(svg_raw(
                    delivery_icon_svg(deliv, p.on_surface_variant, row_bg),
                    w,
                    12.0,
                ).flex_none());
            }
        }
        top_line = top_line.child(
            ty::label_medium(format_thread_time(last.ts, now))
                .flex_none()
                .font_weight(if unread { SEMIBOLD } else { crate::ui::typography::REGULAR })
                .text_color(if unread { p.primary } else { p.on_surface_variant }),
        );
    }
    if app.settings.vip_chats.contains(&key) {
        top_line = top_line.child(svg_icon(ICON_STAR, 14.0, p.tertiary).flex_none());
    }
    if thread.pinned {
        top_line = top_line.child(svg_icon(
            ICON_PIN_OUTLINED,
            14.0,
            p.on_surface_variant.alpha(0.7),
        ).flex_none());
    }

    // Bottom line: typing / draft / preview, then the @ and unread badges.
    let preview: AnyElement = if app.settings.hide_previews {
        ty::body_medium("Message hidden")
            .flex_1()
            .min_w(px(0.0))
            .truncate()
            .text_color(p.on_surface_variant)
            .into_any_element()
    } else if let Some((who, _)) = typing {
        let label = if is_group && !who.is_empty() && !app.settings.hide_names {
            format!("{who} is typing…")
        } else {
            "typing…".to_string()
        };
        ty::body_medium(label)
            .flex_1()
            .min_w(px(0.0))
            .truncate()
            .text_color(p.primary)
            .into_any_element()
    } else if let Some(d) = draft {
        row()
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .child(
                ty::body_medium("Draft: ")
                    .flex_none()
                    .whitespace_nowrap()
                    .font_weight(SEMIBOLD)
                    .text_color(p.primary),
            )
            .child(
                ty::body_medium(d)
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(p.on_surface_variant),
            )
            .into_any_element()
    } else if let Some(msg) = &thread.last_message {
        let body = if msg.recalled {
            "Message recalled".to_string()
        } else if !msg.text.trim().is_empty() {
            msg.text.split_whitespace().collect::<Vec<_>>().join(" ")
        } else if let Some(att) = &msg.attachment {
            match att.kind.as_deref() {
                Some("photo") => "📷 Photo".to_string(),
                Some("video") => "🎬 Video".to_string(),
                Some("gif") => "GIF".to_string(),
                Some("sticker") => "Sticker".to_string(),
                Some("voice") => "🎤 Voice message".to_string(),
                Some("call") => "📞 Call".to_string(),
                Some("poll") => "📊 Poll".to_string(),
                _ => format!(
                    "📎 {}",
                    att.title.as_deref().filter(|s| !s.is_empty()).unwrap_or("Attachment")
                ),
            }
        } else {
            String::new()
        };
        // Android prefixes the sender only in groups.
        let line = if !is_group || msg.recalled {
            body
        } else if msg.is_self {
            format!("You: {body}")
        } else if !msg.from_name.is_empty() && !app.settings.hide_names {
            format!("{}: {body}", msg.from_name)
        } else {
            body
        };
        let mut t = ty::body_medium(line)
            .flex_1()
            .min_w(px(0.0))
            .truncate()
            .text_color(if unread { p.on_surface } else { p.on_surface_variant });
        if msg.recalled {
            t = t.italic();
        } else if unread {
            t = t.font_weight(SEMIBOLD);
        }
        t.into_any_element()
    } else {
        ty::body_medium("").flex_1().into_any_element()
    };

    let mut bottom_line = row().w_full().child(preview);
    if thread.last_message.as_ref().is_some_and(|m| m.mentions_me && unread) {
        bottom_line = bottom_line.child(
            div().ml(px(8.0)).flex_none().child(count_badge("@", p.primary, p.on_primary)),
        );
    }
    if unread {
        let label = if thread.unread > 99 { "99+".to_string() } else { thread.unread.to_string() };
        let (bg, fg) = if thread.is_muted() { (p.outline, p.surface) } else { (p.primary, p.on_primary) };
        let badge = count_badge(label, bg, fg);
        // The badge pops in on a spring when a count first appears or changes.
        let badge_key = format!("b:{key}:{}", thread.unread);
        let badge: AnyElement = if env.seen.fresh(&badge_key) {
            badge
                .with_spring(
                    SharedString::from(format!("tl-badge-{key}-{}", thread.unread)),
                    SpringAnimation::new(env.motion.fast_spatial()).to(1.0_f32).from(0.0_f32),
                    |el, t: f32| {
                        let s = t.clamp(0.0, 1.25);
                        el.opacity(t.clamp(0.0, 1.0)).h(px(22.0 * s)).min_w(px(22.0 * s))
                    },
                )
                .into_any_element()
        } else {
            badge.into_any_element()
        };
        bottom_line = bottom_line.child(div().ml(px(6.0)).flex_none().child(badge));
    }

    let avatar_el = avatar(
        &thread.name,
        app.avatar_image(&thread.avatar),
        &key,
        is_group,
        46.0,
        app.settings.hide_avatars,
        p,
    );

    let button = pressable(SharedString::from(format!("tl-row-{key}")), p.on_surface)
        .radius(16.0)
        .w_full()
        .px(px(8.0))
        .py(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .motion(env.motion)
        .on_click_msg(Message::SelectThread(thread.thread_ref()), cx)
        .child(avatar_el)
        .child(
            col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(top_line)
                .child(bottom_line),
        );

    // The open chat is a 16px rounded secondaryContainer card that fades in on a spring.
    let highlight = div()
        .absolute()
        .inset_0()
        .rounded(px(16.0))
        .with_spring(
            SharedString::from(format!("tl-hl-{key}")),
            SpringAnimation::new(env.motion.effects()).to(selected),
            {
                let c = p.secondary_container;
                move |el: Div, v: gpui_kit::AnimationPhase| el.bg(c.alpha(v.0.clamp(0.0, 1.0)))
            },
        );

    let wrapper = div()
        .w_full()
        .px(px(8.0))
        .py(px(1.0))
        .on_mouse_down(
            MouseButton::Right,
            ZaloApp::on_event::<MouseDownEvent>(Message::ToggleThreadMenu(key.clone()), cx),
        )
        .child(div().relative().w_full().child(highlight).child(button));

    rise_in(wrapper, env, ix, &format!("r:{key}"), &format!("tl-rise-{key}"))
}

/// Rows rise in with a short stagger on first appearance (first ~10 rows only).
fn rise_in(el: Div, env: &Env, ix: usize, seen_key: &str, id: &str) -> AnyElement {
    if ix < 10 && env.seen.fresh(seen_key) {
        el.with_spring(
            SharedString::from(id.to_string()),
            SpringAnimation::new(env.motion.spatial())
                .to(1.0_f32)
                .from(-0.10 * ix as f32),
            |el, t: f32| {
                let t = t.clamp(0.0, 1.0);
                el.opacity(t).relative().top(px((1.0 - t) * 16.0))
            },
        )
        .into_any_element()
    } else {
        el.into_any_element()
    }
}

fn contact_row(
    app: &ZaloApp,
    env: &Env,
    id: String,
    name: String,
    avatar_url: String,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let p = &env.p;
    pressable(SharedString::from(format!("tl-contact-{id}")), p.on_surface)
        .w_full()
        .px(px(16.0))
        .py(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.0))
        .motion(env.motion)
        .on_click_msg(Message::OpenUserThread { user_id: id.clone(), name: name.clone() }, cx)
        .child(avatar(
            &name,
            app.avatar_image(&avatar_url),
            &format!("user:{id}"),
            false,
            40.0,
            app.settings.hide_avatars,
            p,
        ))
        .child(
            ty::body_large(shown_name(app, "user", &name))
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_color(p.on_surface),
        )
        .into_any_element()
}

fn hit_row(
    app: &ZaloApp,
    env: &Env,
    hit: &crate::models::MessageSearchHit,
    idx: usize,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let p = &env.p;
    let tref = crate::models::ThreadRef::new(hit.thread_kind.clone(), hit.thread_id.clone());
    let thread = app.threads.iter().find(|t| t.kind == tref.kind && t.id == tref.id);
    let title = if !hit.thread_name.is_empty() {
        hit.thread_name.clone()
    } else if let Some(t) = thread {
        t.name.clone()
    } else {
        hit.thread_id.clone()
    };
    let title = shown_name(app, &hit.thread_kind, &title);
    let avatar_img = thread.and_then(|t| app.avatar_image(&t.avatar));
    let snippet: AnyElement = if app.settings.hide_previews {
        ty::body_medium("Message hidden")
            .truncate()
            .text_color(p.on_surface_variant)
            .into_any_element()
    } else {
        let text = hit.message.text.replace('\n', " ");
        let (shown, ranges) = highlight_snippet(&text, &env.q_folded);
        let style = HighlightStyle {
            color: Some(p.primary.to_hsla()),
            font_weight: Some(BOLD),
            ..Default::default()
        };
        div()
            .font_family(ty::ROBOTO)
            .text_size(px(14.0))
            .font_weight(ty::REGULAR)
            .line_height(px(20.0))
            .truncate()
            .text_color(p.on_surface_variant)
            .child(StyledText::new(shown).with_highlights(ranges.into_iter().map(|r| (r, style))))
            .into_any_element()
    };
    pressable(SharedString::from(format!("tl-hit-{idx}")), p.on_surface)
        .w_full()
        .px(px(16.0))
        .py(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .motion(env.motion)
        .on_click_msg(Message::SelectThread(tref.clone()), cx)
        .child(avatar(
            &title,
            avatar_img,
            &tref.key(),
            hit.thread_kind == "group",
            52.0,
            app.settings.hide_avatars,
            p,
        ))
        .child(
            col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    row()
                        .w_full()
                        .gap(px(8.0))
                        .child(
                            ty::title_medium(title)
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .font_weight(MEDIUM)
                                .text_color(p.on_surface),
                        )
                        .child(
                            ty::label_medium(format_thread_time(hit.message.ts, env.now))
                                .flex_none()
                                .text_color(p.on_surface_variant),
                        ),
                )
                .child(div().w_full().min_w(px(0.0)).overflow_hidden().child(snippet)),
        )
        .into_any_element()
}

/// Finds `q_folded` in `text` ignoring case and diacritics (as `fold_for_search` does) and returns
/// the text to show (starting a little before the first match, with an ellipsis) plus the byte ranges
/// of every match in it.
fn highlight_snippet(text: &str, q_folded: &str) -> (String, Vec<std::ops::Range<usize>>) {
    if q_folded.is_empty() {
        return (text.to_string(), Vec::new());
    }
    // folded[i] belongs to original char orig[i].
    let chars: Vec<char> = text.chars().collect();
    let mut folded: Vec<char> = Vec::with_capacity(chars.len());
    let mut orig: Vec<usize> = Vec::with_capacity(chars.len());
    for (i, c) in chars.iter().enumerate() {
        let mut buf = [0u8; 4];
        for fc in fold_for_search(c.encode_utf8(&mut buf)).chars() {
            folded.push(fc);
            orig.push(i);
        }
    }
    let q: Vec<char> = q_folded.chars().collect();
    let mut char_ranges: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i + q.len() <= folded.len() {
        if folded[i..i + q.len()] == q[..] {
            let start = orig[i];
            let end = orig[i + q.len() - 1] + 1;
            char_ranges.push((start, end));
            i += q.len();
        } else {
            i += 1;
        }
    }
    let first = char_ranges.first().map(|r| r.0).unwrap_or(0);
    let skip = first.saturating_sub(18);
    let prefix = if skip > 0 { "…" } else { "" };
    let mut shown = String::from(prefix);
    let mut byte_of_char: Vec<usize> = Vec::with_capacity(chars.len() + 1);
    for (ci, c) in chars.iter().enumerate() {
        if ci >= skip {
            byte_of_char.push(shown.len());
            shown.push(*c);
        } else {
            byte_of_char.push(0);
        }
    }
    byte_of_char.push(shown.len());
    let ranges = char_ranges
        .into_iter()
        .filter(|(s, _)| *s >= skip)
        .map(|(s, e)| byte_of_char[s]..byte_of_char[e])
        .collect();
    (shown, ranges)
}

// ============================================================================
// Thread actions sheet
// ============================================================================

/// `ThreadActionsSheet`: chat header, then Pin, Mute, VIP, Read/Unread, Move to main, Hide, and Delete.
fn thread_actions_sheet(
    app: &ZaloApp,
    thread: &ThreadSummary,
    p: &M3Palette,
    progress: f32,
    cx: &mut Context<ZaloApp>,
) -> AnyElement {
    let key = thread.key();
    let tref = thread.thread_ref();
    let is_group = thread.kind == "group";
    let hidden = app.settings.hidden_chats.contains(&key);
    let friend_ids: HashSet<&str> = app.friends.iter().map(|f| f.id.as_str()).collect();
    let is_request = is_request_thread(app, thread, &key, &friend_ids);
    let vip = app.settings.vip_chats.contains(&key);

    let mut subtitle_parts = Vec::new();
    if is_group {
        subtitle_parts.push("Group");
    }
    if thread.pinned {
        subtitle_parts.push("Pinned");
    }
    if thread.is_muted() {
        subtitle_parts.push("Muted");
    }
    let mut title_col = col()
        .flex_1()
        .min_w(px(0.0))
        .child(ty::styled(display_name(app, thread), 15.0, MEDIUM, 21.0).truncate().text_color(p.on_surface));
    if !subtitle_parts.is_empty() {
        title_col = title_col.child(
            ty::body_small(subtitle_parts.join(" · ")).text_color(p.on_surface_variant),
        );
    }
    let header = row()
        .w_full()
        .px(px(20.0))
        .py(px(8.0))
        .gap(px(14.0))
        .child(avatar(
            &thread.name,
            app.avatar_image(&thread.avatar),
            &key,
            is_group,
            44.0,
            app.settings.hide_avatars,
            p,
        ))
        .child(title_col);

    let rule = || div().px(px(20.0)).py(px(8.0)).child(divider(p).bg(p.outline_variant.alpha(0.6)));

    let mut c = col().w_full().child(header).child(rule());
    c = c.child(sheet_action_row(
        "sheet-pin",
        if thread.pinned { ICON_PIN } else { ICON_PIN_OUTLINED },
        if thread.pinned { "Unpin" } else { "Pin" },
        false,
        p,
        Message::TogglePinThread { tref: tref.clone(), pinned: !thread.pinned },
        cx,
    ));
    c = c.child(if thread.is_muted() {
        sheet_action_row(
            "sheet-mute",
            ICON_UNMUTE,
            "Unmute",
            false,
            p,
            Message::MuteThread { tref: tref.clone(), duration: None },
            cx,
        )
    } else {
        sheet_action_row(
            "sheet-mute",
            ICON_MUTE,
            "Mute…",
            false,
            p,
            Message::OpenMuteModal(tref.clone()),
            cx,
        )
    });
    c = c.child(sheet_action_row(
        "sheet-vip",
        ICON_STAR,
        if vip { "Remove from VIP" } else { "Add to VIP" },
        false,
        p,
        Message::ToggleVipChat(key.clone()),
        cx,
    ));
    c = c.child(if thread.unread > 0 {
        sheet_action_row(
            "sheet-read",
            ICON_DRAFTS,
            "Mark as read",
            false,
            p,
            Message::MarkThreadRead(tref.clone()),
            cx,
        )
    } else {
        sheet_action_row(
            "sheet-read",
            ICON_MARK_UNREAD,
            "Mark as unread",
            false,
            p,
            Message::MarkThreadUnread(tref.clone()),
            cx,
        )
    });
    if is_request {
        c = c.child(sheet_action_row(
            "sheet-move",
            ICON_MARK_UNREAD,
            "Move to main list",
            false,
            p,
            Message::MoveRequestToMain(key.clone()),
            cx,
        ));
    }
    c = c.child(if hidden {
        sheet_action_row(
            "sheet-hide",
            ICON_VISIBILITY,
            "Unhide",
            false,
            p,
            Message::ToggleHideThread(key.clone()),
            cx,
        )
    } else {
        sheet_action_row(
            "sheet-hide",
            ICON_EYE_OFF,
            "Hide chat",
            false,
            p,
            Message::ToggleHideThread(key.clone()),
            cx,
        )
    });
    c = c.child(rule());
    c = c.child(sheet_action_row(
        "sheet-delete",
        ICON_DELETE,
        "Delete",
        true,
        p,
        Message::OpenDeleteModal(tref),
        cx,
    ));

    bottom_sheet(c, p, progress, Message::ToggleThreadMenu(key), cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_cache_reuses_items_until_data_filter_or_search_changes() {
        let cache = ItemsCache::default();
        let key = ListKey {
            revision: 1,
            filter: ThreadFilter::All,
            label: None,
            hidden: false,
            requests: false,
            search_open: false,
            disconnected: false,
            paused: false,
        };
        let items = |key| cache.get(key, || ThreadListItems {
            items: Rc::new(vec![Item::Footer]),
            q_folded: Rc::default(),
        }).items;
        let mut previous = items(key);
        for next in [
            ListKey { revision: 2, ..key },
            ListKey { revision: 2, filter: ThreadFilter::Unread, ..key },
            ListKey { revision: 2, filter: ThreadFilter::Unread, search_open: true, ..key },
            ListKey { revision: 3, filter: ThreadFilter::Unread, search_open: true, ..key },
        ] {
            let current = items(next);
            assert!(!Rc::ptr_eq(&previous, &current));
            assert!(Rc::ptr_eq(&current, &items(next)));
            previous = current;
        }
    }
}
