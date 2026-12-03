//! Material 3 Expressive Settings Screen with all 8 subpages:
//! 1. Appearance (live MiniChatPreview with 5-click 4x faster mode unlock, 7 accents + Windows System Accent,
//!    Dark mode, Tinted chat bg, Pure black AMOLED, Reduced motion)
//! 2. Privacy & Security (App Lock PIN setup & timeout, Screen Privacy quick toggles)
//! 3. Notifications & Calls (Desktop toast notifications, hide preview, audio input/output pickers)
//! 4. Chats (Hide official accounts)
//! 5. Extras (all 17 sections, off by default: Privacy prefs, Hide on screen, Messages, Labels,
//!    Quick replies editor, Notes & reminders, Translation, Alert keywords, Quiet hours + VIPs +
//!    Message requests, Stickers extras, Scheduled messages queue, Call recording, Chat export,
//!    Chat wallpaper, Data saver, Encrypted `.zalobak` Backup & Restore)
//! 6. Connection (`This PC` vs `Remote server`, Android Relay with live scannable SVG QR +
//!    LAN/Tailscale/Custom URL switcher + Copy/Regenerate token + connected clients, Eco Tray,
//!    Start with Windows, Pause/Resume listener)
//! 7. Account (Sync messages from phone, Restart core, Log out)
//! 8. Developer (Perf overlay toggle, Call log, Replay log + Replay mode, Socket log, Startup log)

use iced::widget::{
    button, column, container, horizontal_space, mouse_area, pick_list, row, scrollable, slider,
    text_input, toggler,
};
use crate::ui::typography::text;
use iced::{Alignment, Element, Length, Padding};

use crate::models::{ChatAccent, ThemeMode};
use crate::ui::icons::{
    svg_icon, svg_raw, ICON_BACK, ICON_CHAT, ICON_CHEVRON_RIGHT, ICON_CLOUD, ICON_CODE,
    ICON_COMPUTER, ICON_COPY, ICON_DELETE, ICON_EXTRAS, ICON_LOCK, ICON_PALETTE, ICON_PEOPLE,
    ICON_QR_CODE, ICON_SHIELD, ICON_SYNC, ICON_UNMUTE,
};
use crate::ui::theme::{
    accent_swatch_color, bordered_card_style, card_style, danger_pill_button_style, hex,
    icon_button_style, m3_pick_list_style, m3_scrollable_style,
    m3_slider_style, m3_toggler_style, menu_item_button_style, outlined_button_style,
    pill_button_style, pill_input_style, tonal_button_style, M3Palette,
};
use crate::ui::typography as ty;
use crate::ui::widgets::{
    avatar_widget, connected_button_group, expressive_settings_group, four_x_badge, pill_chip,
};
use crate::ui::{Message, SettingsPage, ZaloApp};
use crate::utils::{format_bytes, format_clock};

fn page_title(page: SettingsPage) -> &'static str {
    match page {
        SettingsPage::Top => "Settings",
        SettingsPage::Appearance => "Appearance",
        SettingsPage::Privacy => "Privacy & security",
        SettingsPage::Notifications => "Notifications & calls",
        SettingsPage::Chats => "Chats",
        SettingsPage::Extras => "Extras",
        SettingsPage::Connection => "Connection",
        SettingsPage::Account => "Account",
        SettingsPage::Developer => "Developer",
    }
}

/// Settings, laid out like Android's `SettingsScreen`: a `MediumFlexibleTopAppBar` (back + headline title),
/// then either the category list (profile card + grouped category rows) or one category's page, in a single
/// centered column.
pub fn view_settings<'a>(app: &'a ZaloApp, palette: M3Palette) -> Element<'a, Message> {
    let p = palette;
    let page = app.settings_page;

    let back = if page == SettingsPage::Top {
        Message::OpenSettings(false)
    } else {
        Message::SelectSettingsPage(SettingsPage::Top)
    };
    let mut action_row = row![
        button(svg_icon(ICON_BACK, 24.0, p.on_surface))
            .padding(8)
            .on_press(back)
            .style(icon_button_style(p, None)),
        horizontal_space(),
    ]
    .align_y(Alignment::Center)
    .height(Length::Fixed(64.0))
    .padding([0, 4]);
    if p.ultra_expressive {
        action_row = action_row.push(container(four_x_badge(42.0, true)).padding([0, 12]));
    }
    // The headline sits in the same centered 720px column as the page, so on a wide window it lines up
    // with the cards below it instead of hugging the window edge.
    let top_bar = column![
        action_row,
        container(
            container(ty::headline_medium(page_title(page)).color(p.on_surface))
                .max_width(720)
                .width(Length::Fill)
                .padding(Padding {
                    top: 0.0,
                    right: 16.0,
                    bottom: 12.0,
                    left: 16.0,
                }),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center),
    ];

    let page_body: Element<'_, Message> = match page {
        SettingsPage::Top => view_top_page(app, p),
        SettingsPage::Appearance => view_appearance_page(app, p),
        SettingsPage::Privacy => view_privacy_page(app, p),
        SettingsPage::Notifications => view_notifications_page(app, p),
        SettingsPage::Chats => view_chats_page(app, p),
        SettingsPage::Extras => view_extras_page(app, p),
        SettingsPage::Connection => view_connection_page(app, p),
        SettingsPage::Account => view_account_page(app, p),
        SettingsPage::Developer => view_developer_page(app, p),
    };

    let content = scrollable(
        container(
            container(page_body)
                .max_width(720)
                .width(Length::Fill)
                .padding(Padding {
                    top: 8.0,
                    right: 16.0,
                    bottom: 32.0,
                    left: 16.0,
                }),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center),
    )
    .height(Length::Fill)
    .width(Length::Fill)
    .style(m3_scrollable_style(p));

    container(column![top_bar, content].width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| card_style(p.background, 0.0))
        .into()
}

/// `SettingsPage.TOP`: profile card, the categories, and Developer on its own.
fn view_top_page<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let ap = &app.settings.appearance;
    let mut col = column![].spacing(16).width(Length::Fill);

    if app.status.is_logged_in() {
        let name = app.status.own_name.as_deref().unwrap_or("Zalo account");
        let avatar = app
            .status
            .own_avatar
            .as_deref()
            .and_then(|u| app.image_cache.get(u).map(Vec::as_slice));
        let key = app.status.own_id.clone().unwrap_or_else(|| "me".to_string());
        col = col.push(
            container(
                row![
                    avatar_widget(name, avatar, &key, false, 64.0, app.settings.hide_avatars, &p),
                    column![
                        ty::title_large(name).color(p.on_surface),
                        ty::body_medium("Logged in to Zalo").color(p.on_surface_variant),
                    ]
                    .spacing(2),
                ]
                .spacing(16)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding(16)
            .style(move |_| card_style(p.surface_container_low, 24.0)),
        );
    }

    let appearance_summary = {
        let mut parts = vec![ap.theme_mode.label().to_string()];
        parts.push(if ap.dynamic_color {
            "Windows accent".to_string()
        } else {
            ap.accent.label().to_string()
        });
        if ap.amoled_black {
            parts.push("Pure black".to_string());
        }
        parts.join(" · ")
    };
    let categories = vec![
        category_row(ICON_PALETTE, "Appearance", appearance_summary, SettingsPage::Appearance, p),
        category_row(
            ICON_LOCK,
            "Privacy & security",
            if app.settings.app_lock_enabled {
                "App lock on"
            } else {
                "App lock off"
            }
            .to_string(),
            SettingsPage::Privacy,
            p,
        ),
        category_row(
            ICON_UNMUTE,
            "Notifications & calls",
            if app.settings.notifications_enabled {
                "Desktop notifications, audio devices"
            } else {
                "Desktop notifications off"
            }
            .to_string(),
            SettingsPage::Notifications,
            p,
        ),
        category_row(
            ICON_CHAT,
            "Chats",
            if app.settings.hide_official_accounts {
                "Official accounts hidden · Storage & cache"
            } else {
                "Official accounts shown · Storage & cache"
            }
            .to_string(),
            SettingsPage::Chats,
            p,
        ),
        category_row(
            ICON_EXTRAS,
            "Extras",
            "Optional features, all off at first".to_string(),
            SettingsPage::Extras,
            p,
        ),
        category_row(
            ICON_CLOUD,
            "Connection",
            "This PC, remote server, relay to Android".to_string(),
            SettingsPage::Connection,
            p,
        ),
        category_row(
            ICON_PEOPLE,
            "Account",
            "Sync, restart, log out".to_string(),
            SettingsPage::Account,
            p,
        ),
    ];
    col = col.push(expressive_settings_group(categories, p));
    col = col.push(expressive_settings_group(
        vec![category_row(
            ICON_CODE,
            "Developer",
            "Logs and debugging".to_string(),
            SettingsPage::Developer,
            p,
        )],
        p,
    ));
    col.into()
}

/// `SettingsCategoryRow`: a `ListItem` with a leading icon, title, one-line summary and a chevron.
fn category_row<'a>(
    icon: &'static str,
    title: &'a str,
    summary: String,
    page: SettingsPage,
    p: M3Palette,
) -> Element<'a, Message> {
    button(
        row![
            svg_icon(icon, 24.0, p.on_surface_variant),
            column![
                ty::body_large(title).color(p.on_surface),
                ty::one_line(ty::body_medium(summary).color(p.on_surface_variant)),
            ]
            .spacing(2)
            .width(Length::Fill),
            svg_icon(ICON_CHEVRON_RIGHT, 24.0, p.on_surface_variant),
        ]
        .spacing(16)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([12, 16])
    .on_press(Message::SelectSettingsPage(page))
    // 24px hover so it never pokes past the grouped card's rounded corners.
    .style(menu_item_button_style(p, 24.0))
    .into()
}

/// `SectionHeader` on a settings page: `titleSmall` SemiBold, lined up with the grouped cards' edge.
fn settings_header<'a>(title: &'a str, p: &M3Palette) -> Element<'a, Message> {
    container(
        ty::title_small(title)
            .font(ty::SEMIBOLD)
            .color(p.on_surface),
    )
    .padding(Padding {
        top: 16.0,
        right: 0.0,
        bottom: 8.0,
        left: 0.0,
    })
    .into()
}

/// M3 `ListItem` with a trailing `Switch`; clicking anywhere on the row toggles it.
fn toggle_row<'a>(
    title: &'a str,
    subtitle: impl iced::widget::text::IntoFragment<'a>,
    checked: bool,
    on_toggle: impl Fn(bool) -> Message + 'a,
    p: M3Palette,
) -> Element<'a, Message> {
    let row_msg = on_toggle(!checked);
    button(
        row![
            column![
                ty::body_large(title).color(p.on_surface),
                ty::body_medium(subtitle).color(p.on_surface_variant),
            ]
            .spacing(2)
            .width(Length::Fill),
            toggler(checked)
                .on_toggle(on_toggle)
                .size(28)
                .style(m3_toggler_style(p)),
        ]
        .spacing(16)
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([12, 16])
    .on_press(row_msg)
    .style(menu_item_button_style(p, 24.0))
    .into()
}

// ============================================================================
// 1. Appearance
// ============================================================================
fn view_appearance_page<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let ap = &app.settings.appearance;

    // Live MiniChatPreview (5 clicks unlocks 4x faster mode!)
    let preview_card = mouse_area(
        container(
            column![
                row![
                    text("Live chat preview").size(12).color(p.on_surface_variant),
                    horizontal_space(),
                    if ap.ultra_expressive {
                        four_x_badge(48.0, true)
                    } else {
                        text("M3 Expressive").size(11).color(p.primary).into()
                    }
                ]
                .align_y(Alignment::Center),
                row![
                    container(
                        text("Hey! Loving the new native M3E theme ✨")
                            .size(13)
                            .color(p.chat.on_incoming)
                    )
                    .padding([9, 13])
                    .style(move |_| card_style(p.chat.incoming, 18.0)),
                    horizontal_space(),
                ],
                row![
                    horizontal_space(),
                    container(
                        text("Zero WebView2, instant startup!")
                            .size(13)
                            .color(p.chat.on_outgoing)
                    )
                    .padding([9, 13])
                    .style(move |_| card_style(p.chat.outgoing, 18.0)),
                ],
            ]
            .spacing(8),
        )
        .padding(16)
        .width(Length::Fill)
        .style(move |_| bordered_card_style(p.chat.chat_bg, p.outline_variant, 1.0, 24.0)),
    )
    .on_press(Message::TapAppearancePreview);

    // 7 Accent Swatches
    let mut swatch_row = row![].spacing(10).align_y(Alignment::Center);
    for accent in ChatAccent::ALL {
        let swatch = accent_swatch_color(accent);
        let selected = !ap.dynamic_color && ap.accent == accent;
        swatch_row = swatch_row.push(
            button(
                column![
                    container(text(if selected { "✓" } else { "" }).size(14).color(hex(0xFFFFFF)))
                        .width(Length::Fixed(34.0))
                        .height(Length::Fixed(34.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| {
                            let mut st = card_style(swatch, 999.0);
                            if selected {
                                st.border.width = 2.5;
                                st.border.color = p.on_surface;
                            }
                            st
                        }),
                    text(accent.label()).size(10).color(p.on_surface_variant),
                ]
                .spacing(4)
                .align_x(Alignment::Center),
            )
            .padding(4)
            .on_press(Message::SetAccent(accent))
            .style(icon_button_style(p, None)),
        );
    }

    let theme_mode_bar = connected_button_group(
        vec![
            (
                "System".to_string(),
                ap.theme_mode == ThemeMode::System,
                Message::SetThemeMode(ThemeMode::System),
            ),
            (
                "Light".to_string(),
                ap.theme_mode == ThemeMode::Light,
                Message::SetThemeMode(ThemeMode::Light),
            ),
            (
                "Dark".to_string(),
                ap.theme_mode == ThemeMode::Dark,
                Message::SetThemeMode(ThemeMode::Dark),
            ),
        ],
        p,
    );

    let accent_card = container(
        column![
            text("Accent color").size(14).color(p.on_surface),
            swatch_row,
        ]
        .spacing(10),
    )
    .padding([14, 16]);

    let mode_card = container(
        column![
            text("Dark mode").size(14).color(p.on_surface),
            theme_mode_bar,
        ]
        .spacing(10),
    )
    .padding([14, 16]);

    let sys_accent_sub = match &app.system_accent_hex {
        Some(h) => format!("Use your Windows DWM accent color ({h})"),
        None => "Match your Windows system accent color".to_string(),
    };

    let mut items = vec![
        accent_card.into(),
        toggle_row(
            "Windows System Accent",
            sys_accent_sub,
            ap.dynamic_color,
            Message::SetDynamicColor,
            p,
        ),
        mode_card.into(),
        toggle_row(
            "Tinted chat background",
            "Subtle tint of your accent color behind messages",
            ap.tinted_background,
            Message::SetTintedBackground,
            p,
        ),
        toggle_row(
            "Pure black (AMOLED)",
            "True #000000 surfaces in dark mode with elevated card ladder",
            ap.amoled_black,
            Message::SetAmoledBlack,
            p,
        ),
        toggle_row(
            "Reduced motion",
            "Minimize animations and subtle waves",
            app.settings.reduced_motion,
            Message::SetReducedMotion,
            p,
        ),
        toggle_row(
            "Low memory mode",
            "Draw without the graphics card: about 70 MB less memory, a bit more CPU while \
             scrolling. Applies after a restart.",
            app.settings.software_rendering,
            Message::SetSoftwareRendering,
            p,
        ),
    ];

    if ap.ultra_expressive {
        items.push(toggle_row(
            "4x faster mode",
            "Oversized SoftBurst M3 Expressive controls (Easter egg)",
            ap.ultra_expressive,
            Message::SetUltraExpressive,
            p,
        ));
    }

    column![
        preview_card,
        expressive_settings_group(items, p),
    ]
    .spacing(12)
    .into()
}

// ============================================================================
// 2. Privacy & Security
// ============================================================================
fn view_privacy_page<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let lock_items = vec![
        toggle_row(
            "App Lock PIN",
            "Require a PIN when opening or returning to Zalỏ",
            app.settings.app_lock_enabled,
            Message::ToggleAppLock,
            p,
        ),
        container(
            row![
                text_input("Set / update 4+ digit PIN…", &app.pin_setup_input)
                    .on_input(Message::PinSetupInputChanged)
                    .secure(true)
                    .padding([9, 14])
                    .size(13)
                    .style(pill_input_style(p, 16.0)),
                button(text("Save PIN").size(13))
                    .padding([9, 16])
                    .on_press(Message::SaveAppLockPin)
                    .style(pill_button_style(p)),
                if app.settings.app_lock_enabled {
                    Element::from(
                        button(text("Lock now").size(12))
                            .padding([9, 14])
                            .on_press(Message::LockNow)
                            .style(tonal_button_style(p, false)),
                    )
                } else {
                    text("").into()
                }
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([12, 16])
        .into(),
        container(
            column![
                row![
                    text("Auto-lock timeout").size(14).color(p.on_surface),
                    horizontal_space(),
                    text(format!("{}s", app.settings.app_lock_timeout_secs))
                        .size(13)
                        .color(p.primary),
                ],
                slider(
                    15.0..=600.0,
                    app.settings.app_lock_timeout_secs as f32,
                    |v| Message::SetAppLockTimeout(v as u64),
                )
                .style(m3_slider_style(p)),
            ]
            .spacing(8),
        )
        .padding([12, 16])
        .into(),
    ];

    let screen_privacy_items = vec![
        toggle_row(
            "Hide chat previews",
            "Mask message snippets in the conversation list",
            app.settings.hide_previews,
            Message::SetHidePreviews,
            p,
        ),
        toggle_row(
            "Obscure messages",
            "Blur/mask message bubbles until you click to peek",
            app.settings.hide_messages,
            Message::SetHideMessages,
            p,
        ),
        toggle_row(
            "Hide avatars",
            "Replace profile photos and initials with generic icons",
            app.settings.hide_avatars,
            Message::SetHideAvatars,
            p,
        ),
        toggle_row(
            "Hide contact names",
            "Replace display names with generic labels",
            app.settings.hide_names,
            Message::SetHideNames,
            p,
        ),
    ];

    column![
        settings_header("App Lock", &p),
        expressive_settings_group(lock_items, p),
        settings_header("Screen Privacy", &p),
        expressive_settings_group(screen_privacy_items, p),
    ]
    .spacing(8)
    .into()
}

// ============================================================================
// 3. Notifications & Calls
// ============================================================================
fn view_notifications_page<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let notif_items = vec![
        toggle_row(
            "Desktop notifications",
            "Show native Windows toast notifications for incoming messages & calls",
            app.settings.notifications_enabled,
            Message::SetNotificationsEnabled,
            p,
        ),
        toggle_row(
            "Hide notification preview",
            "Only show sender name without message text in toasts",
            app.settings.hide_notification_previews,
            Message::SetHideNotifPreviews,
            p,
        ),
    ];

    let call_items = vec![
        container(
            row![
                column![
                    text("Microphone (Input)").size(14).color(p.on_surface),
                    text("Audio input device used for 1:1 calls and voice messages")
                        .size(12)
                        .color(p.on_surface_variant),
                ]
                .spacing(2)
                .width(Length::Fill),
                pick_list(
                    app.input_devices.as_slice(),
                    app.selected_input_device.as_ref(),
                    Message::SelectInputDevice,
                )
                .placeholder("System default")
                .width(Length::Fixed(220.0))
                .style(m3_pick_list_style(p)),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([13, 16])
        .into(),
        container(
            row![
                column![
                    text("Speaker (Output)").size(14).color(p.on_surface),
                    text("Audio output device used for 1:1 call playback")
                        .size(12)
                        .color(p.on_surface_variant),
                ]
                .spacing(2)
                .width(Length::Fill),
                pick_list(
                    app.output_devices.as_slice(),
                    app.selected_output_device.as_ref(),
                    Message::SelectOutputDevice,
                )
                .placeholder("System default")
                .width(Length::Fixed(220.0))
                .style(m3_pick_list_style(p)),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([13, 16])
        .into(),
        container(
            row![
                text("Refresh audio devices").size(13).color(p.on_surface_variant),
                horizontal_space(),
                button(text("Refresh").size(12))
                    .padding([6, 14])
                    .on_press(Message::RefreshAudioDevices)
                    .style(tonal_button_style(p, false)),
            ]
            .align_y(Alignment::Center),
        )
        .padding([10, 16])
        .into(),
    ];

    column![
        settings_header("Notifications", &p),
        expressive_settings_group(notif_items, p),
        settings_header("Calls & Audio Devices", &p),
        expressive_settings_group(call_items, p),
    ]
    .spacing(8)
    .into()
}

// ============================================================================
// 4. Chats
// ============================================================================
fn storage_stat_row<'a>(
    title: &'a str,
    subtitle: String,
    value: String,
    emphasize: bool,
    p: M3Palette,
) -> Element<'a, Message> {
    let val_text = if emphasize {
        ty::title_small(value).font(ty::SEMIBOLD).color(p.primary)
    } else {
        ty::body_medium(value)
            .font(ty::MEDIUM)
            .color(p.on_surface_variant)
    };
    container(
        row![
            column![
                ty::body_large(title).color(p.on_surface),
                ty::body_medium(subtitle).color(p.on_surface_variant),
            ]
            .spacing(2)
            .width(Length::Fill),
            val_text,
        ]
        .spacing(16)
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([12, 16])
    .into()
}

fn view_chats_page<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let items = vec![toggle_row(
        "Hide official accounts",
        "Move Zalo Official Account conversations into the collapsible hidden section",
        app.settings.hide_official_accounts,
        Message::SetHideOfficialAccounts,
        p,
    )];

    let storage = &app.storage_breakdown;
    let media_files_sub = if storage.media_cache_files == 1 {
        "1 file cached on disk".to_string()
    } else {
        format!("{} files cached on disk", storage.media_cache_files)
    };
    let total_bytes = storage.total_bytes();
    let clear_action_row = container(
        row![
            column![
                ty::body_large("Clear media cache").color(p.on_surface),
                ty::body_medium(
                    "Remove cached photos, stickers, and decoded thumbnails from disk and memory"
                )
                .color(p.on_surface_variant),
            ]
            .spacing(2)
            .width(Length::Fill),
            button(
                row![
                    svg_icon(ICON_DELETE, 16.0, p.on_secondary_container),
                    ty::label_large("Clear media cache").color(p.on_secondary_container),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 14])
            .on_press(Message::ClearMediaCache)
            .style(tonal_button_style(p, false)),
        ]
        .spacing(16)
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([12, 16])
    .into();

    let storage_items = vec![
        storage_stat_row(
            "Cached messages",
            "Local conversation history & store".to_string(),
            format_bytes(storage.messages_bytes as i64),
            false,
            p,
        ),
        storage_stat_row(
            "Media cache",
            media_files_sub,
            format_bytes(storage.media_cache_bytes as i64),
            false,
            p,
        ),
        storage_stat_row(
            "Logs & diagnostics",
            "Startup, socket, and call trace logs".to_string(),
            format_bytes(storage.logs_bytes as i64),
            false,
            p,
        ),
        storage_stat_row(
            "Total app data",
            "All locally stored Zalỏ files".to_string(),
            format_bytes(total_bytes as i64),
            true,
            p,
        ),
        clear_action_row,
    ];

    column![
        expressive_settings_group(items, p),
        settings_header("Storage & cache", &p),
        expressive_settings_group(storage_items, p),
    ]
    .spacing(8)
    .into()
}

// ============================================================================
// 5. Extras (all 17 sections, off by default)
// ============================================================================
fn view_extras_page<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let s = &app.settings;

    // 1. Privacy (Core PUT /api/prefs)
    let core_privacy = expressive_settings_group(
        vec![
            toggle_row(
                "Keep recalled messages",
                "Preserve original content locally when someone recalls a message",
                app.core_prefs.keep_recalled,
                Message::SetKeepRecalled,
                p,
            ),
            toggle_row(
                "Send read receipts",
                "Let others know when you have seen their messages",
                app.core_prefs.read_receipts,
                Message::SetReadReceipts,
                p,
            ),
            toggle_row(
                "Send typing indicators",
                "Show 'typing…' to others while you compose",
                app.core_prefs.send_typing,
                Message::SetSendTyping,
                p,
            ),
        ],
        p,
    );

    // 2. Hide on screen
    let hide_on_screen = expressive_settings_group(
        vec![
            toggle_row(
                "Hide chat previews",
                "Hide message previews in the left pane",
                s.hide_previews,
                Message::SetHidePreviews,
                p,
            ),
            toggle_row(
                "Obscure messages until clicked",
                "Keep message text hidden until you click to peek",
                s.hide_messages,
                Message::SetHideMessages,
                p,
            ),
        ],
        p,
    );

    // 3. Messages extras
    let messages_group = expressive_settings_group(
        vec![
            toggle_row(
                "Double-click to react",
                "Quickly send a ❤️ reaction on double-click",
                s.double_click_react,
                Message::SetDoubleClickReact,
                p,
            ),
            toggle_row(
                "Custom reactions",
                "Allow typing any custom emoji/text in the reaction bar",
                s.custom_reactions,
                Message::SetCustomReactions,
                p,
            ),
            toggle_row(
                "Saved messages",
                "Bookmark important messages into a personal Saved drawer",
                s.saved_messages_enabled,
                Message::SetSavedMessagesEnabled,
                p,
            ),
        ],
        p,
    );

    // 4. Labels
    let labels_group = expressive_settings_group(
        vec![toggle_row(
            "Zalo Labels",
            "Show label filter chips in the thread list and tag chats in Chat Info",
            s.labels_enabled,
            Message::SetLabelsEnabled,
            p,
        )],
        p,
    );

    // 5. Quick replies editor
    let mut qr_list = column![].spacing(6);
    for tpl in &s.quick_replies {
        qr_list = qr_list.push(
            row![
                text(format!("/{}", tpl.shortcut)).size(12).color(p.primary),
                text(&tpl.text).size(12).color(p.on_surface),
                horizontal_space(),
                button(text("Remove").size(11))
                    .padding([3, 8])
                    .on_press(Message::RemoveQuickReply(tpl.id.clone()))
                    .style(outlined_button_style(p)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    let quick_replies_group = expressive_settings_group(
        vec![
            toggle_row(
                "Quick replies (/shortcut)",
                "Type / in any chat to insert reusable templates",
                s.quick_replies_enabled,
                Message::SetQuickRepliesEnabled,
                p,
            ),
            container(
                column![
                    row![
                        text_input("shortcut", &app.new_quick_reply_shortcut)
                            .on_input(Message::QuickReplyShortcutChanged)
                            .width(Length::Fixed(120.0))
                            .padding([7, 10])
                            .size(12)
                            .style(pill_input_style(p, 12.0)),
                        text_input("Template text…", &app.new_quick_reply_text)
                            .on_input(Message::QuickReplyTextChanged)
                            .padding([7, 10])
                            .size(12)
                            .style(pill_input_style(p, 12.0)),
                        button(text("Add").size(12))
                            .padding([7, 14])
                            .on_press(Message::AddQuickReply)
                            .style(pill_button_style(p)),
                    ]
                    .spacing(6),
                    qr_list,
                ]
                .spacing(8),
            )
            .padding([12, 16])
            .into(),
        ],
        p,
    );

    // 6. Notes & reminders
    let mut rem_list = column![].spacing(4);
    for r in &app.reminder_items {
        rem_list = rem_list.push(
            row![
                text(format!("{} · {} ({})", r.thread_name, r.text, format_clock(r.remind_at)))
                    .size(12)
                    .color(p.on_surface),
                horizontal_space(),
                button(text("Cancel").size(11))
                    .padding([3, 8])
                    .on_press(Message::RemoveReminder(r.id.clone()))
                    .style(outlined_button_style(p)),
            ]
            .align_y(Alignment::Center),
        );
    }
    let notes_group = expressive_settings_group(
        vec![
            toggle_row(
                "Private notes & message reminders",
                "Store private per-chat notes and desktop reminders",
                s.notes_reminders_enabled,
                Message::SetNotesRemindersEnabled,
                p,
            ),
            container(
                column![
                    text(format!("Active reminders ({})", app.reminder_items.len()))
                        .size(12)
                        .color(p.on_surface_variant),
                    rem_list,
                ]
                .spacing(6),
            )
            .padding([10, 16])
            .into(),
        ],
        p,
    );

    // 7. Translation
    let translation_group = expressive_settings_group(
        vec![
            toggle_row(
                "Message translation",
                "Translate incoming messages inline from the message menu",
                s.translation_enabled,
                Message::SetTranslationEnabled,
                p,
            ),
            container(
                text_input(
                    "LibreTranslate endpoint (optional, default public API)…",
                    &s.translation_endpoint,
                )
                .on_input(Message::SetTranslationEndpoint)
                .padding([8, 12])
                .size(12)
                .style(pill_input_style(p, 14.0)),
            )
            .padding([10, 16])
            .into(),
        ],
        p,
    );

    // 8. Alert keywords
    let mut kw_row = row![].spacing(6);
    for kw in &s.alert_keywords {
        kw_row = kw_row.push(pill_chip(
            format!("{kw} ×"),
            true,
            Message::RemoveAlertKeyword(kw.clone()),
            p,
        ));
    }
    let alerts_group = expressive_settings_group(
        vec![
            toggle_row(
                "Keyword alerts",
                "Always notify on messages containing your watched keywords",
                s.alerts_enabled,
                Message::SetAlertsEnabled,
                p,
            ),
            container(
                column![
                    row![
                        text_input("Add keyword…", &app.new_alert_keyword)
                            .on_input(Message::AlertKeywordInputChanged)
                            .on_submit(Message::AddAlertKeyword)
                            .padding([7, 12])
                            .size(12)
                            .style(pill_input_style(p, 14.0)),
                        button(text("Add").size(12))
                            .padding([7, 14])
                            .on_press(Message::AddAlertKeyword)
                            .style(tonal_button_style(p, true)),
                    ]
                    .spacing(6),
                    kw_row,
                ]
                .spacing(8),
            )
            .padding([10, 16])
            .into(),
        ],
        p,
    );

    // 9. Quiet hours + VIPs + Message requests
    let quiet_group = expressive_settings_group(
        vec![
            toggle_row(
                "Quiet hours",
                "Silence non-VIP notifications between 22:00 and 07:00",
                s.quiet_hours_enabled,
                Message::SetQuietHoursEnabled,
                p,
            ),
            toggle_row(
                "Message requests folder",
                "Separate messages from non-friends into a collapsible folder",
                s.message_requests_enabled,
                Message::SetMessageRequestsEnabled,
                p,
            ),
        ],
        p,
    );

    // 10. Stickers extras & 11. Scheduled messages queue
    let mut sched_list = column![].spacing(4);
    for item in &app.scheduled_items {
        sched_list = sched_list.push(
            row![
                text(format!(
                    "{}: {} ({})",
                    item.thread_name,
                    item.text,
                    format_clock(item.send_at)
                ))
                .size(12)
                .color(p.on_surface),
                horizontal_space(),
                button(text("Cancel").size(11))
                    .padding([3, 8])
                    .on_press(Message::RemoveScheduledMessage(item.id.clone()))
                    .style(outlined_button_style(p)),
            ]
            .align_y(Alignment::Center),
        );
    }
    let stickers_and_sched = expressive_settings_group(
        vec![
            toggle_row(
                "Sticker favorites & My Stickers",
                "Pin favorite Zalo stickers and custom local stickers",
                s.sticker_extras_enabled,
                Message::SetStickerExtrasEnabled,
                p,
            ),
            toggle_row(
                "Scheduled messages",
                "Queue messages to be delivered automatically at a future time",
                s.scheduled_enabled,
                Message::SetScheduledEnabled,
                p,
            ),
            container(
                column![
                    text(format!("Scheduled queue ({})", app.scheduled_items.len()))
                        .size(12)
                        .color(p.on_surface_variant),
                    sched_list,
                ]
                .spacing(6),
            )
            .padding([10, 16])
            .into(),
        ],
        p,
    );

    // 12-16: Call recording, Chat export, Chat wallpaper, Data saver
    let media_and_calls = expressive_settings_group(
        vec![
            toggle_row(
                "Call recording",
                "Record 1:1 call audio locally to WAV files",
                s.call_recording_enabled,
                Message::SetCallRecordingEnabled,
                p,
            ),
            toggle_row(
                "Call recording consent beep",
                "Play periodic audio tone while recording calls",
                s.call_recording_beep,
                Message::SetCallRecordingBeep,
                p,
            ),
            container(
                row![
                    column![
                        text("Global chat wallpaper").size(14).color(p.on_surface),
                        text(
                            s.wallpaper_path
                                .as_deref()
                                .unwrap_or("No global wallpaper selected")
                        )
                        .size(12)
                        .color(p.on_surface_variant),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(text("Pick image").size(12))
                        .padding([7, 14])
                        .on_press(Message::PickChatWallpaper(None))
                        .style(tonal_button_style(p, false)),
                    if s.wallpaper_path.is_some() {
                        Element::from(
                            button(text("Clear").size(12))
                                .padding([7, 12])
                                .on_press(Message::ClearChatWallpaper(None))
                                .style(outlined_button_style(p)),
                        )
                    } else {
                        text("").into()
                    }
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([12, 16])
            .into(),
            toggle_row(
                "Data saver",
                "Defer automatic media downloads until clicked",
                s.data_saver,
                Message::SetDataSaver,
                p,
            ),
        ],
        p,
    );

    // 17. Encrypted `.zalobak` Backup & Restore
    let backup_group = expressive_settings_group(
        vec![container(
            column![
                row![
                    svg_icon(ICON_SHIELD, 18.0, p.primary),
                    text("Encrypted .zalobak Backup & Restore")
                        .size(14)
                        .color(p.on_surface),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                text("AES-256-GCM + PBKDF2 archive containing your Zalo store, settings, and schedules.")
                    .size(12)
                    .color(p.on_surface_variant),
                text_input("Backup password…", &app.backup_password)
                    .on_input(Message::BackupPasswordChanged)
                    .secure(true)
                    .padding([9, 14])
                    .size(13)
                    .style(pill_input_style(p, 16.0)),
                row![
                    button(text("Export .zalobak").size(13))
                        .padding([9, 18])
                        .on_press(Message::ExportBackup)
                        .style(pill_button_style(p)),
                    button(text("Restore .zalobak").size(13))
                        .padding([9, 18])
                        .on_press(Message::RestoreBackup)
                        .style(outlined_button_style(p)),
                ]
                .spacing(10),
            ]
            .spacing(10),
        )
        .padding([14, 16])
        .into()],
        p,
    );

    column![
        settings_header("Privacy (Core)", &p),
        core_privacy,
        settings_header("Hide on screen", &p),
        hide_on_screen,
        settings_header("Messages", &p),
        messages_group,
        settings_header("Labels", &p),
        labels_group,
        settings_header("Quick replies", &p),
        quick_replies_group,
        settings_header("Notes & Reminders", &p),
        notes_group,
        settings_header("Translation", &p),
        translation_group,
        settings_header("Keyword Alerts", &p),
        alerts_group,
        settings_header("Quiet Hours & Message Requests", &p),
        quiet_group,
        settings_header("Stickers & Scheduled Messages", &p),
        stickers_and_sched,
        settings_header("Calls, Wallpaper & Data Saver", &p),
        media_and_calls,
        settings_header("Encrypted Backup & Restore", &p),
        backup_group,
    ]
    .spacing(8)
    .into()
}

// ============================================================================
// 6. Connection & Android Relay
// ============================================================================
fn view_connection_page<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let srv = &app.settings.server;

    let mode_toggle = connected_button_group(
        vec![
            (
                "This PC (In-process core)".to_string(),
                srv.on_device,
                Message::SetServerOnDevice(true),
            ),
            (
                "Remote server".to_string(),
                !srv.on_device,
                Message::SetServerOnDevice(false),
            ),
        ],
        p,
    );

    let mut conn_items: Vec<Element<'_, Message>> = vec![container(
        column![
            row![
                svg_icon(
                    if srv.on_device { ICON_COMPUTER } else { ICON_CLOUD },
                    18.0,
                    p.primary
                ),
                text("Core mode").size(14).color(p.on_surface),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            mode_toggle,
        ]
        .spacing(10),
    )
    .padding([14, 16])
    .into()];

    if !srv.on_device {
        conn_items.push(
            container(
                column![
                    text_input("Server URL (e.g. http://192.168.1.10:3000)", &srv.server_url)
                        .on_input(Message::SetRemoteServerUrl)
                        .padding([9, 14])
                        .size(13)
                        .style(pill_input_style(p, 16.0)),
                    text_input("Bearer token", &srv.token)
                        .on_input(Message::SetRemoteServerToken)
                        .secure(true)
                        .padding([9, 14])
                        .size(13)
                        .style(pill_input_style(p, 16.0)),
                    row![
                        horizontal_space(),
                        button(text("Connect to server").size(13))
                            .padding([8, 18])
                            .on_press(Message::ApplyServerSettings)
                            .style(pill_button_style(p)),
                    ],
                ]
                .spacing(10),
            )
            .padding([14, 16])
            .into(),
        );
    }

    // Built-in Android Relay Server Card
    let relay = app.relay_status.as_ref();
    let relay_enabled = relay.is_some_and(|r| r.enabled);
    let relay_running = relay.is_some_and(|r| r.running);
    let connected_clients = relay.map(|r| r.connected_clients).unwrap_or(0);

    let mut relay_body = column![
        row![
            svg_icon(ICON_QR_CODE, 20.0, p.primary),
            column![
                text("Relay to Android").size(15).color(p.on_surface),
                text(if relay_running {
                    format!("Running · {connected_clients} Android client(s) connected")
                } else {
                    "Share this PC's Zalỏ session with your Android app over LAN or Tailscale"
                        .to_string()
                })
                .size(12)
                .color(if relay_running {
                    p.primary
                } else {
                    p.on_surface_variant
                }),
            ]
            .spacing(2)
            .width(Length::Fill),
            toggler(relay_enabled)
                .on_toggle(Message::ToggleRelay)
                .size(28)
                .style(m3_toggler_style(p)),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
        row![
            text_input("Bind host (0.0.0.0)", &app.relay_host_input)
                .on_input(Message::RelayHostChanged)
                .width(Length::Fixed(160.0))
                .padding([8, 12])
                .size(12)
                .style(pill_input_style(p, 14.0)),
            text_input("Port (3000)", &app.relay_port_input)
                .on_input(Message::RelayPortChanged)
                .width(Length::Fixed(96.0))
                .padding([8, 12])
                .size(12)
                .style(pill_input_style(p, 14.0)),
            text_input("Custom public URL (optional)", &app.relay_custom_url_input)
                .on_input(Message::RelayCustomUrlChanged)
                .padding([8, 12])
                .size(12)
                .style(pill_input_style(p, 14.0)),
            button(text("Apply").size(12))
                .padding([8, 14])
                .on_press(Message::ApplyRelayConfig { regenerate_token: false })
                .style(tonal_button_style(p, true)),
        ]
        .spacing(6),
    ]
    .spacing(12);

    if let Some(r) = relay {
        if let Some(err) = &r.error {
            relay_body = relay_body.push(
                container(text(err).size(12).color(p.on_error_container))
                    .padding([8, 12])
                    .width(Length::Fill)
                    .style(move |_| card_style(p.error_container, 12.0)),
            );
        }
        if r.enabled && !r.urls.is_empty() {
            let mut url_chips = row![].spacing(6);
            for u in &r.urls {
                let selected = u.url == r.selected_url;
                url_chips = url_chips.push(pill_chip(
                    format!("{}: {}", u.label, u.url),
                    selected,
                    Message::SelectRelayUrl(u.url.clone()),
                    p,
                ));
            }
            relay_body = relay_body.push(
                scrollable(url_chips)
                    .direction(scrollable::Direction::Horizontal(
                        scrollable::Scrollbar::new().width(3).scroller_width(3),
                    ))
                    .style(m3_scrollable_style(p)),
            );
        }
        if r.enabled && !r.qr_svg.is_empty() {
            let qr_box = container(svg_raw(r.qr_svg.clone(), 196.0, 196.0))
                .padding(12)
                .style(|_| card_style(hex(0xFFFFFF), 20.0));

            let token_col = column![
                text("Scan with Zalỏ Android → Settings → Connection")
                    .size(13)
                    .color(p.on_surface),
                text(format!("Endpoint: {}", r.selected_url))
                    .size(12)
                    .color(p.primary),
                text(format!("Token: {}", r.token))
                    .size(11)
                    .color(p.on_surface_variant),
                row![
                    button(
                        row![
                            svg_icon(ICON_COPY, 14.0, p.on_primary_container),
                            text("Copy pairing URI").size(12),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center)
                    )
                    .padding([7, 12])
                    .on_press(Message::CopyText(r.pairing_uri.clone()))
                    .style(tonal_button_style(p, true)),
                    button(text("Copy token").size(12))
                        .padding([7, 12])
                        .on_press(Message::CopyText(r.token.clone()))
                        .style(outlined_button_style(p)),
                    button(text("Regenerate token").size(12))
                        .padding([7, 12])
                        .on_press(Message::ApplyRelayConfig { regenerate_token: true })
                        .style(outlined_button_style(p)),
                ]
                .spacing(8),
            ]
            .spacing(8);

            relay_body = relay_body.push(
                row![qr_box, token_col]
                    .spacing(16)
                    .align_y(Alignment::Center),
            );
        }
    }

    // Desktop Tray, Autostart, Pause/Resume
    let desktop_items = vec![
        toggle_row(
            "Eco Tray Mode (Minimize to system tray)",
            "Closing the window hides Zalỏ to the system tray instead of quitting",
            app.settings.eco_tray_mode,
            Message::SetEcoTrayMode,
            p,
        ),
        toggle_row(
            "Start with Windows",
            "Launch Zalỏ automatically when you sign in to Windows",
            app.settings.autostart,
            Message::SetAutostart,
            p,
        ),
        container(
            row![
                column![
                    text("Zalo listener").size(14).color(p.on_surface),
                    text(if app.status.is_paused() {
                        "Paused — not receiving realtime events"
                    } else {
                        "Active — receiving messages and calls"
                    })
                    .size(12)
                    .color(p.on_surface_variant),
                ]
                .spacing(2)
                .width(Length::Fill),
                button(text(if app.status.is_paused() { "Resume" } else { "Pause" }).size(12))
                    .padding([8, 16])
                    .on_press(if app.status.is_paused() {
                        Message::ResumeListener
                    } else {
                        Message::PauseListener
                    })
                    .style(tonal_button_style(p, app.status.is_paused())),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([12, 16])
        .into(),
    ];

    column![
        settings_header("Server Connection", &p),
        expressive_settings_group(conn_items, p),
        settings_header("Android Relay Server", &p),
        expressive_settings_group(vec![container(relay_body).padding([14, 16]).into()], p),
        settings_header("Desktop Integration", &p),
        expressive_settings_group(desktop_items, p),
    ]
    .spacing(8)
    .into()
}

// ============================================================================
// 7. Account
// ============================================================================
fn view_account_page<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let own_name = app.status.own_name.as_deref().unwrap_or("Not signed in");
    let own_id = app.status.own_id.as_deref().unwrap_or("—");

    let items = vec![
        container(
            column![
                text(own_name).size(16).color(p.on_surface),
                text(format!("Account ID: {own_id} · State: {}", app.status.state))
                    .size(12)
                    .color(p.on_surface_variant),
            ]
            .spacing(3),
        )
        .padding([14, 16])
        .into(),
        container(
            row![
                column![
                    text("Sync messages from phone").size(14).color(p.on_surface),
                    text("Pull historical conversations from the Zalo mobile app")
                        .size(12)
                        .color(p.on_surface_variant),
                ]
                .spacing(2)
                .width(Length::Fill),
                button(
                    row![
                        svg_icon(ICON_SYNC, 15.0, p.on_primary_container),
                        text("Sync").size(12),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center)
                )
                .padding([8, 16])
                .on_press(Message::OpenHistorySyncModal)
                .style(tonal_button_style(p, true)),
            ]
            .align_y(Alignment::Center),
        )
        .padding([12, 16])
        .into(),
        container(
            row![
                column![
                    text("Restart embedded core").size(14).color(p.on_surface),
                    text("Cleanly restart the local Rust Zalo engine")
                        .size(12)
                        .color(p.on_surface_variant),
                ]
                .spacing(2)
                .width(Length::Fill),
                button(text("Restart core").size(12))
                    .padding([8, 16])
                    .on_press(Message::RestartCore)
                    .style(outlined_button_style(p)),
            ]
            .align_y(Alignment::Center),
        )
        .padding([12, 16])
        .into(),
        container(
            row![
                column![
                    text("Log out").size(14).color(p.error),
                    text("Clear session credentials and return to QR login")
                        .size(12)
                        .color(p.on_surface_variant),
                ]
                .spacing(2)
                .width(Length::Fill),
                button(text("Log out").size(12))
                    .padding([8, 16])
                    .on_press(Message::Logout)
                    .style(danger_pill_button_style(p)),
            ]
            .align_y(Alignment::Center),
        )
        .padding([12, 16])
        .into(),
    ];

    column![
        settings_header("Account", &p),
        expressive_settings_group(items, p),
    ]
    .spacing(8)
    .into()
}

// ============================================================================
// 8. Developer
// ============================================================================
fn view_developer_page<'a>(app: &'a ZaloApp, p: M3Palette) -> Element<'a, Message> {
    let replay_modes = connected_button_group(
        vec![
            (
                "null".to_string(),
                app.replay_mode == "null",
                Message::SetReplayMode("null".to_string()),
            ),
            (
                "newest".to_string(),
                app.replay_mode == "newest",
                Message::SetReplayMode("newest".to_string()),
            ),
            (
                "page".to_string(),
                app.replay_mode == "page",
                Message::SetReplayMode("page".to_string()),
            ),
        ],
        p,
    );

    let items = vec![
        toggle_row(
            "Performance overlay",
            "Show frame counter and cache stats pill",
            app.settings.perf_overlay,
            Message::SetPerfOverlay,
            p,
        ),
        container(
            column![
                text("Replay mode").size(14).color(p.on_surface),
                replay_modes,
            ]
            .spacing(8),
        )
        .padding([12, 16])
        .into(),
        container(
            row![
                button(text("Call log").size(12))
                    .padding([7, 12])
                    .on_press(Message::FetchDebugLog("call".to_string()))
                    .style(tonal_button_style(p, false)),
                button(text("Replay log").size(12))
                    .padding([7, 12])
                    .on_press(Message::FetchDebugLog("replay".to_string()))
                    .style(tonal_button_style(p, false)),
                button(text("Socket log").size(12))
                    .padding([7, 12])
                    .on_press(Message::FetchDebugLog("socket".to_string()))
                    .style(tonal_button_style(p, false)),
                button(text("Startup log").size(12))
                    .padding([7, 12])
                    .on_press(Message::FetchDebugLog("startup".to_string()))
                    .style(tonal_button_style(p, false)),
                horizontal_space(),
                button(text("Copy").size(12))
                    .padding([7, 12])
                    .on_press(Message::CopyText(app.debug_log_text.clone()))
                    .style(outlined_button_style(p)),
            ]
            .spacing(6),
        )
        .padding([12, 16])
        .into(),
    ];

    let mut col = column![
        settings_header("Developer & Diagnostics", &p),
        expressive_settings_group(items, p),
    ]
    .spacing(10);

    if !app.debug_log_text.is_empty() || !app.debug_log_title.is_empty() {
        col = col.push(
            container(
                column![
                    text(&app.debug_log_title).size(13).color(p.primary),
                    scrollable(
                        text(if app.debug_log_text.is_empty() {
                            "(empty)"
                        } else {
                            &app.debug_log_text
                        })
                        .size(11)
                        .color(p.on_surface_variant)
                    )
                    .height(Length::Fixed(240.0))
                    .style(m3_scrollable_style(p)),
                ]
                .spacing(6),
            )
            .padding(14)
            .width(Length::Fill)
            .style(move |_| card_style(p.surface_container_low, 18.0)),
        );
    }

    col.into()
}
