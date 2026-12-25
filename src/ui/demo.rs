//! Demo mode for development and screenshots: `ZALO_DEMO=1` fills the app with sample chats so
//! every screen can be seen without a Zalo session. Backend events are ignored while it is on.
//!
//! `ZALO_DEMO_VIEW` picks what is on screen at start:
//! `list` (default), `chat`, `info`, `info:group-owner`, `info:group-member`, `group:readonly`,
//! `search`, `menu`, `sheet`, `select`, `focus`, `composer`,
//! `settings`, `settings:<page>` (appearance, privacy, notifications, chats, extras, connection,
//! account, developer), `modal:<name>` (contacts, forward, poll, sync, saved, lightbox, mute,
//! delete, schedule, reminder), `lock`, `lock:pin`, `lock:hello`, `login`, `call:incoming`,
//! `call:connected`, `hidden:search` and `hidden:pin` (two chats are hidden behind the PIN 7193),
//! `hidden:unknown`, `hidden:unavailable`.
//! `ZALO_DEMO_SIZE=WxH` sets the window size (e.g. `420x760` for the narrow layout).

use crate::models::{
    ActiveCall, Attachment, ChatMessage, ConcealedChats, ConcealedList, GroupLinkInfo, GroupMember,
    Person, Quote, ReactionSummary, SessionStatus, ThreadRef, ThreadSummary, ThemeMode,
};
use crate::ui::{
    ActiveModal, ComposerPanel, ContactsTab, GroupLocks, GroupRole, HelloAvailability, Question,
    SettingsPage, ThreadInfoState, ZaloApp,
};
use crate::utils::now_ms;

/// The requested demo view, if demo mode is on.
pub fn requested() -> Option<String> {
    std::env::var("ZALO_DEMO")
        .ok()
        .filter(|v| !v.is_empty() && v != "0")
        .map(|_| std::env::var("ZALO_DEMO_VIEW").unwrap_or_else(|_| "list".to_string()))
}

/// Requested window size, if any.
pub fn window_size() -> Option<(f32, f32)> {
    let raw = std::env::var("ZALO_DEMO_SIZE").ok()?;
    let (w, h) = raw.split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

fn msg(
    thread: &ThreadRef,
    id: &str,
    from: (&str, &str),
    is_self: bool,
    minutes_ago: i64,
    text: &str,
) -> ChatMessage {
    ChatMessage {
        id: id.to_string(),
        cli_msg_id: id.to_string(),
        thread_id: thread.id.clone(),
        thread_kind: thread.kind.clone(),
        from_id: from.0.to_string(),
        from_name: from.1.to_string(),
        is_self,
        ts: now_ms() - minutes_ago * 60_000,
        msg_type: "webchat".to_string(),
        text: text.to_string(),
        status: if is_self { Some("seen".to_string()) } else { None },
        ..Default::default()
    }
}

fn thread(kind: &str, id: &str, name: &str, last: ChatMessage, unread: i32) -> ThreadSummary {
    ThreadSummary {
        id: id.to_string(),
        kind: kind.to_string(),
        name: name.to_string(),
        avatar: String::new(),
        last_message: Some(last),
        unread,
        pinned: false,
        muted_until: None,
        is_official_account: false,
    }
}

/// Fills `app` with sample data and opens the requested view.
pub fn populate(app: &mut ZaloApp, view: &str) {
    app.demo = true;
    let me = ("me", "Minh Anh");
    app.status = SessionStatus {
        state: "ready".to_string(),
        own_id: Some(me.0.to_string()),
        own_name: Some(me.1.to_string()),
        ..Default::default()
    };
    // Screenshots are deterministic: light unless asked (headless X reports a dark system theme).
    app.settings.appearance.theme_mode = if std::env::var("ZALO_DEMO_DARK").is_ok() {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };

    if std::env::var_os("ZALO_DEMO_GOLD_BLACK").is_some() {
        app.settings.appearance.theme_mode = ThemeMode::Dark;
        app.settings.appearance.dynamic_color = false;
        app.settings.appearance.accent = crate::models::ChatAccent::Gold;
        app.settings.appearance.amoled_black = true;
    }
    let linh = ThreadRef::new("user", "linh");
    let team = ThreadRef::new("group", "team");
    let mom = ThreadRef::new("user", "mom");
    let duc = ThreadRef::new("user", "duc");
    let family = ThreadRef::new("group", "family");
    let bank = ThreadRef::new("user", "bank");
    let hoa = ThreadRef::new("user", "hoa");
    let book = ThreadRef::new("group", "book");

    let linh_msgs = vec![
        msg(&linh, "l1", ("linh", "Linh Trần"), false, 190, "Chào cậu! Cuối tuần này rảnh không? 😊"),
        msg(&linh, "l2", ("linh", "Linh Trần"), false, 189, "Có quán cà phê mới mở ở Quận 3, view đẹp lắm"),
        msg(&linh, "l3", me, true, 150, "Rảnh nè! Thứ bảy được không?"),
        msg(&linh, "l4", me, true, 149, "Mình đi tầm 9h sáng nhé"),
        {
            let mut m = msg(&linh, "l5", ("linh", "Linh Trần"), false, 120, "Ok luôn! Để mình rủ thêm Hoa");
            m.reactions = vec![ReactionSummary {
                key: "heart".to_string(),
                emoji: "❤️".to_string(),
                count: 1,
                mine: true,
                people: 1,
                mine_count: 1,
            }];
            m
        },
        {
            let mut m = msg(&linh, "l6", me, true, 60, "Tuyệt, nhớ mang theo cuốn sách hôm trước nha");
            m.quote = Some(Quote {
                msg_id: "l5".to_string(),
                from_id: "linh".to_string(),
                from_name: "Linh Trần".to_string(),
                text: "Ok luôn! Để mình rủ thêm Hoa".to_string(),
            });
            m
        },
        {
            let mut m = msg(&linh, "l7", ("linh", "Linh Trần"), false, 30, "");
            m.msg_type = "share.file".to_string();
            m.attachment = Some(Attachment {
                kind: Some("file".to_string()),
                title: Some("Thực đơn quán.pdf".to_string()),
                size: Some(1_482_000),
                file_ext: Some("pdf".to_string()),
                ..Default::default()
            });
            m
        },
        msg(&linh, "l8", ("linh", "Linh Trần"), false, 3, "Đây là menu nè, xem trước đi 📄"),
        msg(&linh, "l9", me, true, 1, "Cảm ơn nha! Hẹn thứ bảy 👋"),
    ];
    let team_msgs = vec![
        msg(&team, "t1", ("duc", "Đức Nguyễn"), false, 300, "Mọi người ơi, deadline sprint là thứ sáu nhé"),
        msg(&team, "t2", ("hoa", "Hoa Lê"), false, 290, "Em đang làm phần giao diện, mai xong ạ"),
        msg(&team, "t3", ("hoa", "Hoa Lê"), false, 289, "Animation chuyển trang mượt lắm rồi 🎉"),
        msg(&team, "t4", me, true, 200, "Tuyệt vời! Mình review chiều nay"),
        {
            let mut m = msg(&team, "t5", ("duc", "Đức Nguyễn"), false, 12, "@Minh Anh xem giúp PR mới nhé");
            m.mentions_me = true;
            m
        },
    ];
    let mom_last = msg(&mom, "m1", ("mom", "Mẹ"), false, 45, "Con nhớ ăn cơm đầy đủ nha");
    let duc_last = msg(&duc, "d1", me, true, 600, "Ok anh, để em gửi file sau");
    let family_last = msg(&family, "f1", ("dad", "Bố"), false, 1500, "Tết này cả nhà về quê nhé");
    let mut bank_last = msg(&bank, "b1", ("bank", "VCB Digibank"), false, 5, "Mã OTP của bạn là 482913. Không chia sẻ mã này.");
    bank_last.otp = Some("482913".to_string());
    let hoa_last = msg(&hoa, "h1", ("hoa", "Hoa Lê"), false, 3000, "Gửi bạn ảnh hôm qua nè");
    let book_last = msg(&book, "k1", ("an", "An Phạm"), false, 9000, "Tháng này mình đọc 'Nhà giả kim' nhé");
    let (quan, surprise) = (ThreadRef::new("user", "quan"), ThreadRef::new("group", "surprise"));
    let quan_last = msg(&quan, "q1", ("quan", "Quân Phạm"), false, 20, "Tối nay gọi cho anh nhé");
    let surprise_last = msg(&surprise, "s1", ("linh", "Linh Trần"), false, 80, "Đừng để Hoa biết nha 🤫");

    let mut threads = vec![
        thread("user", "linh", "Linh Trần", linh_msgs.last().cloned().unwrap(), 0),
        thread("group", "team", "Team Zalỏ 🚀", team_msgs.last().cloned().unwrap(), 3),
        thread("user", "mom", "Mẹ", mom_last, 1),
        thread("user", "bank", "VCB Digibank", bank_last, 1),
        thread("user", "duc", "Đức Nguyễn", duc_last, 0),
        thread("group", "family", "Gia đình", family_last, 0),
        thread("user", "hoa", "Hoa Lê", hoa_last, 0),
        thread("group", "book", "CLB Đọc sách", book_last, 0),
        thread("user", "quan", "Quân Phạm", quan_last, 1),
        thread("group", "surprise", "Sinh nhật Hoa 🎂", surprise_last, 0),
    ];
    threads[0].pinned = true;
    threads[2].pinned = true;
    threads[5].muted_until = Some(now_ms() + 3_600_000);
    threads[3].is_official_account = true;
    app.no_more_history_threads.extend(threads.iter().map(ThreadSummary::key));
    app.concealed = match view {
        "hidden:unknown" => ConcealedChats::Unknown,
        "hidden:unavailable" => ConcealedChats::Unavailable,
        _ => ConcealedChats::Known(ConcealedList {
            pin_md5: zalo_proto::md5_hex(b"7193"),
            chats: ["user:quan".to_string(), "group:surprise".to_string()].into(),
        }),
    };
    app.set_threads(threads);
    app.messages_by_thread.insert(linh.key(), linh_msgs);
    app.messages_by_thread.insert(team.key(), team_msgs);
    app.friends = vec![
        Person { id: "linh".into(), name: "Linh Trần".into(), avatar: String::new() },
        Person { id: "duc".into(), name: "Đức Nguyễn".into(), avatar: String::new() },
        Person { id: "hoa".into(), name: "Hoa Lê".into(), avatar: String::new() },
        Person { id: "mom".into(), name: "Mẹ".into(), avatar: String::new() },
    ];
    app.typing_by_thread.insert(team.key(), ("Hoa Lê".to_string(), now_ms()));

    let open = |app: &mut ZaloApp, t: &ThreadRef| app.active_thread = Some(t.clone());
    match view {
        "chat" | "composer" | "chat:search" => {
            open(app, &linh);
            if view == "composer" {
                app.composer_text = "Hẹn gặp lại".to_string();
                app.composer_panel = ComposerPanel::Emoji;
            } else if view == "chat:search" {
                app.in_chat_search_open = true;
                app.in_chat_search_query = "hoa".to_string();
                app.in_chat_search_cursor = 0;
            }
        }
        "chat:otp" => {
            let mut missed_call = msg(&bank, "b0", ("bank", "VCB Digibank"), false, 15, "");
            missed_call.attachment = Some(Attachment {
                kind: Some("call".to_string()),
                call: Some(crate::models::CallLogInfo {
                    video: false,
                    missed: true,
                    outgoing: false,
                }),
                ..Default::default()
            });
            let mut voice_note = msg(&bank, "b_voice", ("bank", "VCB Digibank"), false, 10, "");
            voice_note.attachment = Some(Attachment {
                kind: Some("voice".to_string()),
                href: Some("https://cdn.example/voice.m4a".to_string()),
                duration: Some(15_000),
                ..Default::default()
            });
            let bank_msg = app.threads[3].last_message.clone().unwrap();
            app.messages_by_thread
                .insert(bank.key(), vec![missed_call, voice_note, bank_msg]);
            open(app, &bank);
        }
        "group" => open(app, &team),
        "info" => {
            open(app, &linh);
            app.chat_info_open = true;
        }
        // Group info as the owner, or as a plain member of a group that locks renaming, pinning,
        // polls and posting (`group:readonly` shows the chat itself).
        "info:group-owner" | "info:group-member" | "group:readonly" => {
            let owner = view == "info:group-owner";
            let locks = GroupLocks { rename: true, pin: true, create_note: true, create_poll: true, send: true };
            let member = |id: &str, name: &str| GroupMember { id: id.into(), name: name.into() };
            app.thread_info.insert(
                team.key(),
                ThreadInfoState {
                    members: vec![member("hoa", "Hoa Lê"), member("duc", "Đức Nguyễn"), member("linh", "Linh Trần")],
                    creator_id: Some(if owner { "me" } else { "hoa" }.into()),
                    deputies: vec!["duc".into()],
                    group_link: Some(GroupLinkInfo { enabled: true, link: Some("https://zalo.me/g/demo123".into()) }),
                    own_role: Some(if owner { GroupRole::Owner } else { GroupRole::Member }),
                    locks,
                    ..Default::default()
                },
            );
            open(app, &team);
            app.chat_info_open = view != "group:readonly";
        }
        "search" => {
            app.search_open = true;
            app.search_query = "cà phê".to_string();
        }
        "hidden:search" => {
            app.search_open = true;
            app.search_query = "7193".to_string();
        }
        "hidden:pin" => app.active_modal = Some(ActiveModal::HiddenChatPin(ThreadRef::new("user", "quan"))),
        "menu" => app.list_menu_open = true,
        "sheet" => app.thread_menu_open = Some(team.key()),
        "select" => {
            open(app, &linh);
            app.multi_select_mode = true;
            app.selected_msg_ids.insert("l3".to_string());
            app.selected_msg_ids.insert("l4".to_string());
        }
        "focus" => {
            open(app, &linh);
            app.expanded_msg_id = Some("l5".to_string());
        }
        "chat:long" => {
            open(app, &linh);
            let long_msgs = vec![
                msg(
                    &linh,
                    "long1",
                    ("linh", "Linh Trần"),
                    false,
                    12,
                    "https://cdn.example.com/attachments/1310996471511781456/1579305571713028331/very_long_unbroken_filename_without_any_spaces_at_all_2026.png?token=abcdef0123456789abcdef0123456789",
                ),
                msg(
                    &linh,
                    "long2",
                    me,
                    true,
                    10,
                    "Đây là một tin nhắn rất dài để kiểm tra xuống dòng trên cửa sổ nhỏ — kể cả khi có chuỗi dài liên tục như AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA và emoji 🎉🔥❤️🥰🥳!",
                ),
            ];
            app.messages_by_thread
                .entry(linh.key())
                .or_default()
                .extend(long_msgs);
        }
        "lock" | "lock:pin" | "lock:hello" => {
            // `lock`: PIN and Windows Hello; `lock:pin` / `lock:hello`: just one. Hello is shown as
            // available but never prompts by itself here.
            app.app_locked = true;
            app.settings.app_lock_enabled = true;
            if view != "lock:hello" {
                app.settings.app_lock_pin_hash = "demo".to_string();
            }
            if view != "lock:pin" {
                app.settings.app_lock_windows_hello = true;
                app.hello_availability = Some(HelloAvailability::Available);
            }
            app.hello_prompted = true;
        }
        "login" => {
            app.status = SessionStatus {
                state: "logging_in".to_string(),
                ..Default::default()
            };
        }
        "call:incoming" | "call:connected" => {
            open(app, &linh);
            let connected = view == "call:connected";
            app.active_call = Some(ActiveCall {
                call_id: "c1".to_string(),
                caller_id: "linh".to_string(),
                caller_name: "Linh Trần".to_string(),
                video: false,
                state: if connected { "connected" } else { "incoming" }.to_string(),
                connected_at: connected.then(|| now_ms() - 83_000),
                outgoing: false,
                peer_muted: false,
                peer_camera_on: false,
                rings_until: i64::MAX,
            });
        }
        "update" | "settings:update" => {
            use crate::backend::updater::{InstallMethod, PreparedUpdate, UpdateState};
            // A downloaded update waiting for a restart (paths are placeholders; demo mode
            // never installs anything).
            app.update_state = UpdateState::ReadyToInstall {
                version: "0.1.1".to_string(),
                update: PreparedUpdate {
                    path: "/nonexistent/zalom3ui-linux-x86_64.tar.gz".into(),
                    sha256_verified: true,
                    is_portable: false,
                    method: InstallMethod::ReplaceExecutable {
                        staged: "/nonexistent/zalom3ui-windows".into(),
                        target: "/nonexistent/zalom3ui".into(),
                    },
                },
            };
            if view == "settings:update" {
                app.settings_open = true;
                app.settings_page = SettingsPage::Account;
            }
        }
        v if v.starts_with("settings") => {
            app.settings_open = true;
            app.settings_page = match v.split_once(':').map(|(_, p)| p) {
                Some("appearance") => SettingsPage::Appearance,
                Some("privacy") => SettingsPage::Privacy,
                Some("notifications") => SettingsPage::Notifications,
                Some("chats") => SettingsPage::Chats,
                Some("extras") => SettingsPage::Extras,
                Some("connection") => SettingsPage::Connection,
                Some("account") => SettingsPage::Account,
                Some("developer") => SettingsPage::Developer,
                _ => SettingsPage::Top,
            };
        }
        v if v.starts_with("modal:") => {
            open(app, &linh);
            app.active_modal = Some(match &v[6..] {
                "forward" => ActiveModal::Forward { msg_ids: vec!["l5".to_string()] },
                "poll" => ActiveModal::CreatePoll,
                "sync" => {
                    app.history_sync = crate::models::HistorySyncStatus {
                        state: "importing".to_string(),
                        progress: 42,
                        detail: "Saved 420 of 1,000 messages".to_string(),
                        ..Default::default()
                    };
                    ActiveModal::HistorySync
                }
                "saved" => ActiveModal::SavedMessages,
                "lightbox" => ActiveModal::Lightbox {
                    url: String::new(),
                    title: "Ảnh".to_string(),
                },
                "mute" => ActiveModal::MuteThread(linh.clone()),
                "delete" => ActiveModal::Question(Question::delete_chat(linh.clone())),
                "schedule" => ActiveModal::ScheduleSend,
                "reminder" => ActiveModal::SetReminder {
                    thread_key: linh.key(),
                    thread_name: "Linh Trần".to_string(),
                    text: "Mang sách".to_string(),
                },
                _ => ActiveModal::Contacts { tab: ContactsTab::Friends },
            });
        }
        _ => {}
    }
}
