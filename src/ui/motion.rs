//! Material 3 Expressive motion on GPUI.
//!
//! Android's M3 Expressive motion is spring-based. GPUI has real springs (`with_spring`, which keeps
//! velocity when a target changes mid-flight), so motion here is driven by the same spring tokens
//! Compose's `MotionScheme` uses:
//!
//! | token          | standard (ζ, k) | expressive (ζ, k) | use                                   |
//! |----------------|-----------------|-------------------|---------------------------------------|
//! | fast spatial   | 0.9, 1400       | 0.6, 800          | switches, small shape morphs, chips   |
//! | spatial        | 0.9, 700        | 0.8, 380          | sheets, drawers, pages, bubbles       |
//! | slow spatial   | 0.9, 300        | 0.8, 200          | large hero / full-screen moves        |
//! | fast effects   | 1.0, 3800       | 1.0, 3800         | state layers, small fades             |
//! | effects        | 1.0, 1600       | 1.0, 1600         | fades, color changes                  |
//! | slow effects   | 1.0, 800        | 1.0, 800          | scrim, large fades                    |
//!
//! "Ultra expressive" (Settings → Appearance) switches spatial springs to the bouncier expressive
//! scheme. "Reduced motion" sets GPUI's `reduce_motion`, which makes springs, animations and
//! presences jump straight to their end state.
//!
//! Building blocks:
//! - [`Motion`]: the current scheme, read from settings (`app.motion()`).
//! - [`enter`]: a mount animation (fade + slide/rise) for content that just appeared.
//! - [`presence`]: enter *and exit* progress for overlays that leave the tree (dialogs, sheets,
//!   menus, snackbars, drawers). Keep rendering while `sample.should_render()`.
//! - [`spring_value`] helpers via `AnimationExt::with_spring` for state-driven values (a switch thumb
//!   position, a FAB's corner radius while pressed, a chevron's rotation).

use std::time::Duration;

use gpui_kit::base::motion::{Presence, PresencePhase, PresenceSample, Transition};
use gpui_kit::{
    px, AnimationExt as _, App, ElementId, IntoElement, SpringAnimation, SpringConfig, Styled, Window,
};

/// A spring from Material's (damping ratio, stiffness) tokens, unit mass.
pub fn m3_spring(damping_ratio: f32, stiffness: f32) -> SpringConfig {
    SpringConfig::new(stiffness, 2.0 * damping_ratio * stiffness.sqrt(), 1.0)
}

/// The active motion scheme.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Motion {
    /// Bouncier spatial springs (M3 Expressive scheme) instead of the standard scheme.
    pub expressive: bool,
    /// Reduced motion: GPUI finishes every animation at once (set app-wide by `ZaloApp`).
    pub reduced: bool,
}

impl Motion {
    pub fn fast_spatial(&self) -> SpringConfig {
        if self.expressive {
            m3_spring(0.6, 800.0)
        } else {
            m3_spring(0.9, 1400.0)
        }
    }

    pub fn spatial(&self) -> SpringConfig {
        if self.expressive {
            m3_spring(0.8, 380.0)
        } else {
            m3_spring(0.9, 700.0)
        }
    }

    pub fn slow_spatial(&self) -> SpringConfig {
        if self.expressive {
            m3_spring(0.8, 200.0)
        } else {
            m3_spring(0.9, 300.0)
        }
    }

    pub fn fast_effects(&self) -> SpringConfig {
        m3_spring(1.0, 3800.0)
    }

    pub fn effects(&self) -> SpringConfig {
        m3_spring(1.0, 1600.0)
    }

    pub fn slow_effects(&self) -> SpringConfig {
        m3_spring(1.0, 800.0)
    }
}

// ============================================================================
// Easing curves (M3 duration-based tokens, for presences and repeating loops)
// ============================================================================

/// Cubic bezier easing `(x1, y1, x2, y2)`, like CSS `cubic-bezier()`.
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32) -> impl Fn(f32) -> f32 + Clone {
    move |t: f32| {
        let t = t.clamp(0.0, 1.0);
        // Solve x(s) = t for s with Newton steps, then return y(s).
        let bez = |a: f32, b: f32, s: f32| {
            let inv = 1.0 - s;
            3.0 * inv * inv * s * a + 3.0 * inv * s * s * b + s * s * s
        };
        let dbez = |a: f32, b: f32, s: f32| {
            let inv = 1.0 - s;
            3.0 * inv * inv * a + 6.0 * inv * s * (b - a) + 3.0 * s * s * (1.0 - b)
        };
        let mut s = t;
        for _ in 0..6 {
            let x = bez(x1, x2, s) - t;
            let d = dbez(x1, x2, s);
            if d.abs() < 1e-5 {
                break;
            }
            s = (s - x / d).clamp(0.0, 1.0);
        }
        bez(y1, y2, s)
    }
}

/// M3 `emphasized` (decelerate-heavy) easing used for enter/exit of large surfaces.
pub fn emphasized() -> impl Fn(f32) -> f32 + Clone {
    cubic_bezier(0.2, 0.0, 0.0, 1.0)
}

/// M3 `emphasizedDecelerate`: elements entering the screen.
pub fn emphasized_decelerate() -> impl Fn(f32) -> f32 + Clone {
    cubic_bezier(0.05, 0.7, 0.1, 1.0)
}

/// M3 `standard` easing: small utility transitions.
pub fn standard() -> impl Fn(f32) -> f32 + Clone {
    cubic_bezier(0.2, 0.0, 0.0, 1.0)
}

/// M3 duration tokens.
pub mod duration {
    use std::time::Duration;
    pub const SHORT2: Duration = Duration::from_millis(100);
    pub const SHORT4: Duration = Duration::from_millis(200);
    pub const MEDIUM2: Duration = Duration::from_millis(300);
    pub const MEDIUM4: Duration = Duration::from_millis(400);
    pub const LONG2: Duration = Duration::from_millis(500);
}

// ============================================================================
// Mount animations
// ============================================================================

/// How content that just mounted moves in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Enter {
    /// Fade in only.
    Fade,
    /// Fade in while rising `dy` px into place (list items, messages, cards).
    Rise(f32),
    /// Fade in while sliding horizontally from `dx` px (pages pushed from the side).
    Slide(f32),
}

/// Plays `kind` once when `element` first mounts under `id`, on the spatial spring.
///
/// GPUI keeps the spring's state per element id while the element stays on screen, so re-renders
/// don't restart it; an element that leaves and comes back animates in again. Use a stable,
/// unique id (e.g. the message id) or the animation restarts whenever the id changes.
pub fn enter<E>(element: E, id: impl Into<ElementId>, kind: Enter, motion: Motion) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    let spring = match kind {
        Enter::Fade => motion.effects(),
        _ => motion.spatial(),
    };
    element.with_spring(
        id,
        SpringAnimation::new(spring).to(1.0_f32).from(0.0_f32),
        move |el, t: f32| {
            let opacity = t.clamp(0.0, 1.0);
            match kind {
                Enter::Fade => el.opacity(opacity),
                Enter::Rise(dy) => el.opacity(opacity).relative().top(px((1.0 - t) * dy)),
                Enter::Slide(dx) => el.opacity(opacity).relative().left(px((1.0 - t) * dx)),
            }
        },
    )
}

/// Animates a numeric style value toward `target` on `spring`, keeping velocity when `target`
/// changes (a switch thumb's offset, a pressed button's corner radius, a drawer's width).
pub fn spring_value<E>(
    element: E,
    id: impl Into<ElementId>,
    target: f32,
    spring: SpringConfig,
    apply: impl FnOnce(E, f32) -> E + 'static,
) -> impl IntoElement
where
    E: IntoElement + 'static,
{
    element.with_spring(id, SpringAnimation::new(spring).to(target), apply)
}

// ============================================================================
// Enter / exit presence
// ============================================================================

/// Progress of something that enters and exits: `progress` runs 0→1 while entering and back to 0
/// while exiting. Keep rendering the element while [`PresenceSample::should_render`] is true,
/// even after the state that showed it was cleared, so it can animate out.
pub fn presence(
    id: impl Into<SharedId>,
    present: bool,
    duration: Duration,
    window: &mut Window,
    cx: &mut App,
) -> PresenceSample {
    Presence::new(id.into().0, present)
        .transition(Transition::new(duration).ease(emphasized()))
        .sample(window, cx)
}

/// Whether a presence sample is on its way out.
pub fn is_exiting(sample: &PresenceSample) -> bool {
    matches!(sample.phase, PresencePhase::Exiting)
}

/// A presence id (any string).
pub struct SharedId(pub gpui_kit::SharedString);

impl From<&'static str> for SharedId {
    fn from(s: &'static str) -> Self {
        Self(s.into())
    }
}

impl From<String> for SharedId {
    fn from(s: String) -> Self {
        Self(s.into())
    }
}

impl From<gpui_kit::SharedString> for SharedId {
    fn from(s: gpui_kit::SharedString) -> Self {
        Self(s)
    }
}
