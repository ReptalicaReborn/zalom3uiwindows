//! Native 1:1 voice and video call overlay:
//! incoming card (Answer voice / Answer video / Decline), outgoing ringing state, connected view with a
//! live timer, the live remote video frame, Mute, Toggle camera, audio input/output pickers, the call
//! recording indicator and Hang up.
//!
//! Motion: the overlay enters with a scrim fade and the card rising (and animates out after the call
//! ends, from a snapshot of the last call), incoming calls pulse concentric rings behind the caller's
//! avatar while the answer button bobs, the status line fades in on every state change and buttons
//! morph their shape while pressed.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    div, img, px, Animation, AnimationExt as _, AnyElement, Context, Div, ImageSource,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, RenderImage, SharedString,
    Styled as _, StyledImage as _, Window,
};

use crate::models::ActiveCall;
use crate::ui::icons::{
    svg_icon, ICON_CALL, ICON_HANGUP, ICON_MIC, ICON_MIC_OFF, ICON_RECORD, ICON_VIDEOCAM,
    ICON_VIDEOCAM_OFF,
};
use crate::ui::motion::{self, Enter, Motion};
use crate::ui::theme::{elevation_shadow, hex, Color, M3Palette};
use crate::ui::typography as ty;
use crate::ui::widgets::{avatar, col, filled_icon_button, m3_select, row};
use crate::ui::{Message, ZaloApp};
use crate::utils::{format_duration_secs, now_ms};

/// Diameter of the avatar and of the pulse area behind it.
const AVATAR: f32 = 96.0;
const PULSE_BOX: f32 = 184.0;

thread_local! {
    /// The last call that was on screen, so the overlay can animate out after `active_call` clears.
    static LAST_CALL: RefCell<Option<ActiveCall>> = const { RefCell::new(None) };
    /// The GPU-ready copy of the newest remote video frame, keyed by size and a content fingerprint.
    static VIDEO: RefCell<Option<VideoCache>> = const { RefCell::new(None) };
}

struct VideoCache {
    key: (u32, u32, u64),
    image: Arc<RenderImage>,
}

/// The incoming / outgoing / connected call overlay, if a call is active (or still animating out).
pub fn view_call_overlay(
    app: &ZaloApp,
    p: &M3Palette,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) -> Option<AnyElement> {
    let p = *p;
    let motion = app.motion();
    if let Some(call) = app.active_call.as_ref() {
        LAST_CALL.with(|l| *l.borrow_mut() = Some(call.clone()));
    }
    let sample = motion::presence(
        "call-overlay",
        app.active_call.is_some(),
        motion::duration::MEDIUM2,
        window,
        cx,
    );
    if !sample.should_render() {
        LAST_CALL.with(|l| *l.borrow_mut() = None);
        release_video(window);
        return None;
    }
    let call = app.active_call.clone().or_else(|| LAST_CALL.with(|l| l.borrow().clone()))?;
    let t = sample.progress.clamp(0.0, 1.0);

    let caller_name = if call.caller_name.is_empty() {
        format!("User {}", call.caller_id)
    } else {
        call.caller_name.clone()
    };
    let state = call.state.as_str();
    let incoming = state == "incoming";
    let connected = state == "connected";
    let elapsed_secs = call
        .connected_at
        .map(|ts| ((now_ms() - ts).max(0) / 1000) as u64)
        .unwrap_or(0);
    let status_text = match state {
        "incoming" => {
            if call.video { "Incoming video call…" } else { "Incoming voice call…" }.to_string()
        }
        "calling" | "ringing" => "Ringing…".to_string(),
        "connecting" => "Connecting…".to_string(),
        "connected" => format_duration_secs(elapsed_secs),
        other => other.to_string(),
    };

    let avatar_url = app
        .threads
        .iter()
        .find(|th| th.id == call.caller_id)
        .map(|th| th.avatar.clone())
        .unwrap_or_default();
    let avatar_key = format!("user:{}", call.caller_id);
    let make_avatar = |size: f32| {
        avatar(
            &caller_name,
            app.image(&avatar_url),
            &avatar_key,
            false,
            size,
            app.settings.hide_avatars,
            &p,
        )
    };

    let mut content = col().w_full().items_center().gap(px(16.0));

    // ---- Hero: remote video frame, "waiting for video" panel, or the avatar (with pulse rings).
    let want_video = call.video && connected;
    let mut hero_done = false;
    if want_video {
        if let Some((w, h, rgba)) = app.call_video_frame.as_ref() {
            if let Some(image) = video_image(window, *w, *h, rgba) {
                let (fit_w, fit_h) = crate::ui::pictures::fit_in_box(*w, *h, 480.0, 320.0);
                content = content.child(
                    div()
                        .w_full()
                        .max_w(px(480.0))
                        .h(px(320.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(22.0))
                        .overflow_hidden()
                        .bg(hex(0x0B0B0D))
                        .child(
                            img(ImageSource::Render(image))
                                .w(px(fit_w.round()))
                                .h(px(fit_h.round()))
                                .flex_none()
                                .object_fit(ObjectFit::Contain),
                        ),
                );
                hero_done = true;
            }
        }
        if !hero_done {
            content = content.child(
                col()
                    .w_full()
                    .max_w(px(420.0))
                    .h(px(220.0))
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .rounded(px(22.0))
                    .bg(p.surface_container_high)
                    .child(make_avatar(88.0))
                    .child(ty::body_medium("Waiting for remote video…").text_color(p.on_surface_variant)),
            );
            hero_done = true;
        }
    }
    if !hero_done {
        if incoming || state == "calling" || state == "ringing" {
            content = content.child(pulse_hero(make_avatar(AVATAR), incoming, &p, motion));
        } else {
            content = content.child(make_avatar(AVATAR));
        }
    }
    if !want_video {
        release_video(window);
    }

    // ---- Name and state line (the state label fades in on every change).
    content = content
        .child(ty::title_large(caller_name.clone()).text_color(p.on_surface).text_center())
        .child(motion::enter(
            row()
                .gap(px(8.0))
                .when_connected(connected, &p)
                .child(ty::body_medium(status_text).text_color(p.primary).font_weight(ty::MEDIUM)),
            SharedString::from(format!("call-status-{state}")),
            Enter::Fade,
            motion,
        ));

    // ---- Recording and peer-state badges.
    let rec = app.settings.call_recording_enabled && connected;
    let cam_off = call.video && connected && !call.peer_camera_on;
    if rec || call.peer_muted || cam_off {
        let mut badges = row().gap(px(8.0)).flex_wrap().justify_center();
        if rec {
            badges = badges.child(motion::enter(
                badge(Some((ICON_RECORD, hex(0xFFFFFF))), "REC", hex(0xFFFFFF), hex(0xC93B4B)),
                "call-badge-rec",
                Enter::Rise(8.0),
                motion,
            ));
        }
        if call.peer_muted {
            badges = badges.child(motion::enter(
                badge(
                    Some((ICON_MIC_OFF, p.on_secondary_container)),
                    "Peer muted",
                    p.on_secondary_container,
                    p.secondary_container,
                ),
                "call-badge-muted",
                Enter::Rise(8.0),
                motion,
            ));
        }
        if cam_off {
            badges = badges.child(motion::enter(
                badge(
                    Some((ICON_VIDEOCAM_OFF, p.on_secondary_container)),
                    "Camera off",
                    p.on_secondary_container,
                    p.secondary_container,
                ),
                "call-badge-cam",
                Enter::Rise(8.0),
                motion,
            ));
        }
        content = content.child(badges);
    }

    // ---- Controls.
    if incoming {
        let id = call.call_id.clone();
        let decline = labelled_button(
            "Decline",
            filled_icon_button(
                "call-decline",
                ICON_HANGUP,
                64.0,
                p.error,
                p.on_error,
                Message::DeclineCall(id.clone()),
                cx,
            ),
            &p,
        );
        let answer_button = filled_icon_button(
            "call-answer",
            ICON_CALL,
            64.0,
            p.primary,
            p.on_primary,
            Message::AnswerCall {
                call_id: id.clone(),
                video: false,
            },
            cx,
        );
        // The answer button bobs gently to invite a tap; its caption stays in line with the others.
        let answer_button = if motion.reduced {
            answer_button.into_any_element()
        } else {
            div()
                .flex_none()
                .child(answer_button)
                .with_animation(
                    "call-answer-bob",
                    Animation::new(Duration::from_millis(1100)).repeat().with_max_fps(30.0),
                    |el, t| {
                        let wave = (t * std::f32::consts::TAU).sin();
                        el.relative().top(px(-4.0 * wave))
                    },
                )
                .into_any_element()
        };
        let answer = labelled_button("Answer", answer_button, &p);
        let video = labelled_button(
            "Video",
            filled_icon_button(
                "call-answer-video",
                ICON_VIDEOCAM,
                64.0,
                p.secondary_container,
                p.on_secondary_container,
                Message::AnswerCall {
                    call_id: id,
                    video: true,
                },
                cx,
            ),
            &p,
        );
        content = content.child(
            row()
                .gap(px(28.0))
                .pt(px(8.0))
                .items_start()
                .child(decline)
                .child(answer)
                .child(video),
        );
    } else {
        let muted = app.call_muted;
        let cam_on = app.call_camera_on;
        let (mute_bg, mute_fg) = if muted {
            (p.primary_container, p.on_primary_container)
        } else {
            (p.secondary_container, p.on_secondary_container)
        };
        let (cam_bg, cam_fg) = if cam_on {
            (p.primary_container, p.on_primary_container)
        } else {
            (p.secondary_container, p.on_secondary_container)
        };
        content = content.child(
            row()
                .gap(px(24.0))
                .pt(px(8.0))
                .items_start()
                .child(labelled_button(
                    if muted { "Unmute" } else { "Mute" },
                    filled_icon_button(
                        "call-mute",
                        if muted { ICON_MIC_OFF } else { ICON_MIC },
                        60.0,
                        mute_bg,
                        mute_fg,
                        Message::ToggleCallMute,
                        cx,
                    ),
                    &p,
                ))
                .child(labelled_button(
                    if cam_on { "Camera on" } else { "Camera off" },
                    filled_icon_button(
                        "call-camera",
                        if cam_on { ICON_VIDEOCAM } else { ICON_VIDEOCAM_OFF },
                        60.0,
                        cam_bg,
                        cam_fg,
                        Message::ToggleCallCamera,
                        cx,
                    ),
                    &p,
                ))
                .child(labelled_button(
                    "Hang up",
                    filled_icon_button(
                        "call-hangup",
                        ICON_HANGUP,
                        60.0,
                        p.error,
                        p.on_error,
                        Message::HangUpCall,
                        cx,
                    ),
                    &p,
                )),
        );

        // Audio device pickers.
        if !app.input_devices.is_empty() || !app.output_devices.is_empty() {
            let mut devices = row().w_full().gap(px(12.0)).flex_wrap().items_start().justify_center();
            devices = devices.child(device_picker(
                "call-mic",
                "Microphone",
                "Default mic",
                &app.input_devices,
                app.selected_input_device.as_deref(),
                Message::SelectInputDevice,
                &p,
                cx,
            ));
            devices = devices.child(device_picker(
                "call-speaker",
                "Speaker",
                "Default speaker",
                &app.output_devices,
                app.selected_output_device.as_deref(),
                Message::SelectOutputDevice,
                &p,
                cx,
            ));
            content = content.child(devices);
        }
    }

    // ---- Card on a scrim; clicking the scrim never hangs up.
    let card = div()
        .id("call-card")
        .occlude()
        .w_full()
        .max_w(px(560.0))
        .px(px(32.0))
        .py(px(28.0))
        .rounded(px(32.0))
        .bg(p.surface_container_low)
        .border_1()
        .border_color(p.primary.alpha(0.30))
        .shadow(elevation_shadow(&p, 3))
        .relative()
        .top(px((1.0 - t) * 32.0))
        .opacity(t)
        .text_color(p.on_surface)
        .child(content);

    Some(
        div()
            .id("call-overlay")
            .absolute()
            .inset_0()
            .occlude()
            .bg(Color::from_rgba(0.0, 0.0, 0.0, 0.58 * t))
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.0))
            .child(card)
            .into_any_element(),
    )
}

/// A pulsing "live" dot before the running timer; its repeating animation also re-renders the
/// overlay a few times a second so the clock keeps ticking.
trait ConnectedDot {
    fn when_connected(self, connected: bool, p: &M3Palette) -> Self;
}

impl ConnectedDot for Div {
    fn when_connected(self, connected: bool, p: &M3Palette) -> Self {
        if !connected {
            return self;
        }
        let color = p.primary;
        self.child(
            div()
                .size(px(8.0))
                .rounded_full()
                .bg(color)
                .with_animation(
                    "call-live-dot",
                    Animation::new(Duration::from_millis(1600)).repeat().with_max_fps(6.0),
                    |el, t| el.opacity(0.35 + 0.65 * (0.5 + 0.5 * (t * std::f32::consts::TAU).cos())),
                ),
        )
    }
}

/// Concentric rings that expand and fade behind the avatar, staggered by a third of a cycle.
fn pulse_hero(avatar_el: AnyElement, strong: bool, p: &M3Palette, motion: Motion) -> Div {
    let mut hero = div()
        .relative()
        .size(px(PULSE_BOX))
        .flex_none()
        .flex()
        .items_center()
        .justify_center();
    if !motion.reduced {
        // One animation draws all three rings so they share a single (capped) frame timer;
        // separate capped animations each wake the window on their own unaligned schedule.
        let cycle = if strong { 2400 } else { 3200 };
        let color = p.primary;
        hero = hero.child(
            div()
                .absolute()
                .inset(px(0.0))
                .with_animation(
                    "call-rings",
                    Animation::new(Duration::from_millis(cycle)).repeat().with_max_fps(30.0),
                    move |el, t| {
                        el.children((0..3).map(|k| {
                            let ph = (t + k as f32 / 3.0).fract();
                            let e = 1.0 - (1.0 - ph).powi(2);
                            let size = AVATAR + (PULSE_BOX - AVATAR) * e;
                            let alpha = (1.0 - ph) * if strong { 0.30 } else { 0.18 };
                            div()
                                .absolute()
                                .inset(px(0.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(div().rounded_full().size(px(size)).bg(color.alpha(alpha)))
                        }))
                    },
                ),
        );
    }
    hero.child(avatar_el)
}

/// A round action button with its caption underneath.
fn labelled_button(label: &str, button: impl IntoElement, p: &M3Palette) -> Div {
    col()
        .items_center()
        .gap(px(8.0))
        .child(button)
        .child(ty::label_medium(label.to_string()).text_color(p.on_surface_variant).whitespace_nowrap())
}

/// A small pill (`REC`, `Peer muted`, `Camera off`) with an optional 12px icon.
fn badge(icon: Option<(&'static str, Color)>, text: &str, fg: Color, bg: Color) -> Div {
    let mut b = row().h(px(24.0)).px(px(10.0)).gap(px(5.0)).rounded_full().bg(bg);
    if let Some((svg, color)) = icon {
        b = b.child(svg_icon(svg, 12.0, color));
    }
    b.child(ty::label_medium(text.to_string()).text_color(fg).whitespace_nowrap())
}

/// A labelled dropdown over audio devices.
#[allow(clippy::too_many_arguments)]
fn device_picker(
    id: &'static str,
    label: &'static str,
    placeholder: &'static str,
    devices: &[String],
    selected: Option<&str>,
    on_select: fn(String) -> Message,
    p: &M3Palette,
    cx: &Context<ZaloApp>,
) -> Div {
    let options: Vec<(SharedString, Message)> = devices
        .iter()
        .map(|d| (SharedString::from(d.clone()), on_select(d.clone())))
        .collect();
    col()
        .w(px(200.0))
        .flex_none()
        .gap(px(4.0))
        .child(ty::label_medium(label).text_color(p.on_surface_variant))
        .child(m3_select(
            id,
            placeholder,
            selected.map(|s| SharedString::from(s.to_string())),
            options,
            p,
            cx,
        ))
}

// ============================================================================
// Remote video frame -> GPUI image
// ============================================================================

/// A cheap content fingerprint: the length plus ~256 sampled bytes.
fn fingerprint(rgba: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ rgba.len() as u64;
    let step = (rgba.len() / 256).max(1);
    let mut i = 0;
    while i < rgba.len() {
        h ^= rgba[i] as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
        i += step;
    }
    h
}

/// The remote frame as a `RenderImage` (BGRA, as GPUI uploads it), reused while the frame is
/// unchanged; the previous texture is released when a new frame replaces it.
fn video_image(window: &mut Window, w: u32, h: u32, rgba: &[u8]) -> Option<Arc<RenderImage>> {
    if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    let key = (w, h, fingerprint(rgba));
    if let Some(hit) = VIDEO.with(|v| {
        v.borrow()
            .as_ref()
            .filter(|c| c.key == key)
            .map(|c| c.image.clone())
    }) {
        return Some(hit);
    }
    let mut bgra = rgba[..(w as usize) * (h as usize) * 4].to_vec();
    for px4 in bgra.chunks_exact_mut(4) {
        px4.swap(0, 2);
    }
    let buffer = ::image::RgbaImage::from_raw(w, h, bgra)?;
    let image = Arc::new(RenderImage::new(vec![::image::Frame::new(buffer)]));
    let old = VIDEO.with(|v| v.borrow_mut().replace(VideoCache { key, image: image.clone() }));
    if let Some(old) = old {
        let _ = window.drop_image(old.image);
    }
    Some(image)
}

/// Frees the cached video texture (the call left video mode).
fn release_video(window: &mut Window) {
    if let Some(old) = VIDEO.with(|v| v.borrow_mut().take()) {
        let _ = window.drop_image(old.image);
    }
}
