//! The glue between the app's Elm-style controller and GPUI.
//!
//! - [`Task`] mirrors the `iced::Task` API the controller was written against (`none`, `perform`,
//!   `batch`, `done`), so `ZaloApp::update` stays a plain state machine. Futures run on the shared
//!   tokio runtime (the backend is tokio-based); their result message is dispatched back on GPUI's
//!   main thread.
//! - [`Effect`] covers what needs the window: focusing a text field, scrolling the chat, hiding to
//!   the tray, quitting. Effects that need a `Window` are applied at the start of the next render.
//! - [`Inputs`] makes gpui-component text fields behave like controlled inputs: the app state owns
//!   the text, edits come back as messages, and programmatic changes (clearing the composer after
//!   sending, inserting a mention) are pushed into the field.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::OnceLock;

use gpui_kit::base::input::{InputBaseState, InputModeKind};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::{AppContext as _, Context, Entity, EventEmitter, SharedString, Subscription, Window};

use super::{Message, ZaloApp};

// ============================================================================
// Shared tokio runtime
// ============================================================================

static TOKIO: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// The process-wide tokio runtime the backend (core, relay server, HTTP, media) runs on.
pub fn tokio_runtime() -> &'static tokio::runtime::Runtime {
    TOKIO.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(8)
            .thread_keep_alive(std::time::Duration::from_secs(15))
            .enable_all()
            .thread_name("zalo-tokio")
            .build()
            .expect("failed to start the tokio runtime")
    })
}

// ============================================================================
// Task
// ============================================================================

type BoxFuture<M> = Pin<Box<dyn Future<Output = M> + Send + 'static>>;

/// Work an `update` step asks for, in the shape of `iced::Task`.
#[must_use = "a Task does nothing unless returned from update"]
pub enum Task<M> {
    None,
    Done(M),
    Future(BoxFuture<M>),
    Effect(Effect),
    Batch(Vec<Task<M>>),
}

impl<M: Send + 'static> Task<M> {
    /// Nothing to do.
    pub fn none() -> Self {
        Task::None
    }

    /// Dispatches `message` right after the current update.
    pub fn done(message: M) -> Self {
        Task::Done(message)
    }

    /// Runs `future` on the tokio runtime and dispatches `map(output)` when it finishes.
    pub fn perform<T, F>(future: F, map: impl FnOnce(T) -> M + Send + 'static) -> Self
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        Task::Future(Box::pin(async move { map(future.await) }))
    }

    /// Runs every task in `tasks`.
    pub fn batch(tasks: impl IntoIterator<Item = Task<M>>) -> Self {
        let tasks: Vec<Task<M>> = tasks
            .into_iter()
            .filter(|t| !matches!(t, Task::None))
            .collect();
        match tasks.len() {
            0 => Task::None,
            _ => Task::Batch(tasks),
        }
    }

    /// A window or view side effect.
    pub fn effect(effect: Effect) -> Self {
        Task::Effect(effect)
    }

    /// Moves keyboard focus into the text field registered under `key`.
    pub fn focus_input(key: &'static str) -> Self {
        Task::Effect(Effect::FocusInput(key.into()))
    }
}

/// Side effects that act on the window or on view state rather than on `ZaloApp` fields.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Focus the text field registered under this key.
    FocusInput(SharedString),
    /// Type `text` in the message box, over this part of what is there, or else at the caret.
    TypeInComposer { over: Option<Range<usize>>, text: String },
    /// Scroll the open chat so this display row is visible.
    ScrollChatToRow(usize),
    /// Scroll the open chat to the newest message.
    ScrollChatToBottom,
    /// Put text on the clipboard. The window does it: on Linux a clipboard lasts as long as its owner.
    CopyText(String),
    /// Close the window but keep the app running in the tray (eco tray mode).
    HideToTray,
    /// Show (re-open) and focus the window.
    ShowWindow,
    /// Quit the app.
    Quit,
}

// ============================================================================
// Keyboard modifiers
// ============================================================================

/// The modifier keys held down during a key press.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub platform: bool,
}

impl Modifiers {
    pub fn shift(&self) -> bool {
        self.shift
    }
    pub fn control(&self) -> bool {
        self.control
    }
    pub fn alt(&self) -> bool {
        self.alt
    }
    /// Ctrl on Windows and Linux, Cmd on macOS (iced's `command()`).
    pub fn command(&self) -> bool {
        if cfg!(target_os = "macos") {
            self.platform
        } else {
            self.control
        }
    }
}

impl From<&gpui_kit::Modifiers> for Modifiers {
    fn from(m: &gpui_kit::Modifiers) -> Self {
        Self {
            shift: m.shift,
            control: m.control,
            alt: m.alt,
            platform: m.platform,
        }
    }
}

// ============================================================================
// Controlled text inputs
// ============================================================================

/// How a text field is created. Only read when the field is first created; `placeholder` is also
/// kept in sync afterwards.
#[derive(Clone, Default)]
pub struct InputOptions {
    pub placeholder: SharedString,
    /// Password / PIN entry (single-line fields only).
    pub masked: bool,
    /// Multi-line field that grows from `min` to `max` rows (e.g. the composer).
    pub auto_grow: Option<(usize, usize)>,
    /// Pressing Enter emits a submit instead of inserting a newline (multi-line fields).
    pub submit_on_enter: bool,
}

impl InputOptions {
    pub fn placeholder(placeholder: impl Into<SharedString>) -> Self {
        Self {
            placeholder: placeholder.into(),
            ..Default::default()
        }
    }
    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }
    pub fn auto_grow(mut self, min_rows: usize, max_rows: usize) -> Self {
        self.auto_grow = Some((min_rows, max_rows));
        self
    }
    pub fn submit_on_enter(mut self) -> Self {
        self.submit_on_enter = true;
        self
    }
}

type OnChange = Rc<dyn Fn(String) -> Message>;

struct Slot<E> {
    entity: E,
    on_change: OnChange,
    on_submit: Option<Message>,
    placeholder: SharedString,
    _subscription: Subscription,
}

/// The app's text fields, keyed by a stable name (`"composer"`, `"global-search"`,
/// `"poll-option-2"`…). Fields are created the first time they are drawn.
#[derive(Default)]
pub struct Inputs {
    single: RefCell<HashMap<SharedString, Slot<Entity<InputState>>>>,
    multi: RefCell<HashMap<SharedString, Slot<Entity<TextareaState>>>>,
    /// `(key, remaining_frames)`: retried across a few frames so freshly mounted fields focus,
    /// then dropped if the target modal/panel closed before drawing.
    focus_requests: RefCell<Vec<(SharedString, u8)>>,
}

impl Inputs {
    /// Drops every field (used when the window closes; they are rebuilt on the next draw).
    pub fn clear(&self) {
        self.single.borrow_mut().clear();
        self.multi.borrow_mut().clear();
        self.focus_requests.borrow_mut().clear();
    }

    /// The multi-line field registered under this key.
    pub(crate) fn text_area(&self, key: &str) -> Option<Entity<TextareaState>> {
        self.multi.borrow().get(key).map(|slot| slot.entity.clone())
    }

    pub(crate) fn request_focus(&self, key: SharedString) {
        let mut reqs = self.focus_requests.borrow_mut();
        reqs.retain(|(k, _)| k != &key);
        reqs.push((key, 4));
    }

    /// Applies pending focus requests. Called from `render`, where a `Window` is available.
    pub(crate) fn apply_focus_requests(&self, window: &mut Window, cx: &mut Context<ZaloApp>) {
        let pending: Vec<(SharedString, u8)> = self.focus_requests.borrow_mut().drain(..).collect();
        for (key, remaining) in pending {
            if let Some(e) = self.single.borrow().get(&key).map(|s| s.entity.clone()) {
                e.update(cx, |s, cx| {
                    s.focus(window, cx);
                    // What is typed takes the place of what is there, such as a suggested number.
                    s.select_all(window, cx);
                });
            } else if let Some(e) = self.multi.borrow().get(&key).map(|s| s.entity.clone()) {
                e.update(cx, |s, cx| s.focus(window, cx));
            } else if remaining > 1 {
                // Not drawn yet: retry for a few frames, then drop stale requests. Without an
                // animation, there may be no other reason for a next frame.
                self.focus_requests.borrow_mut().push((key, remaining - 1));
                window.request_animation_frame();
            }
        }
    }

    fn handler(&self, key: &SharedString, multi: bool) -> Option<(OnChange, Option<Message>)> {
        if multi {
            self.multi
                .borrow()
                .get(key)
                .map(|s| (s.on_change.clone(), s.on_submit.clone()))
        } else {
            self.single
                .borrow()
                .get(key)
                .map(|s| (s.on_change.clone(), s.on_submit.clone()))
        }
    }
}

fn subscribe_field<M: InputModeKind + 'static>(
    entity: &Entity<InputBaseState<M>>,
    key: SharedString,
    multi: bool,
    cx: &mut Context<ZaloApp>,
) -> Subscription
where
    InputBaseState<M>: EventEmitter<InputEvent>,
{
    cx.subscribe(entity, move |app: &mut ZaloApp, field, event: &InputEvent, cx| {
        let Some((on_change, on_submit)) = app.inputs.handler(&key, multi) else {
            return;
        };
        match event {
            InputEvent::Change => {
                let value = field.read(cx).value().to_string();
                app.dispatch(on_change(value), cx);
            }
            InputEvent::PressEnter { secondary, shift } => {
                if let Some(msg) = on_submit {
                    app.keyboard_modifiers =
                        Modifiers { shift: *shift, control: *secondary, ..Default::default() };
                    app.dispatch(msg, cx);
                }
            }
            _ => {}
        }
    })
}

fn sync_field<M: InputModeKind + 'static>(
    entity: &Entity<InputBaseState<M>>,
    value: &str,
    placeholder: &SharedString,
    placeholder_changed: bool,
    window: &mut Window,
    cx: &mut Context<ZaloApp>,
) {
    let (differs, composing) = {
        let state = entity.read(cx);
        (state.value().as_ref() != value, state.is_composing())
    };
    // Never overwrite text mid-composition: the IME (Telex/VNI via UniKey/EVKey, CJK) owns it.
    if differs && !composing {
        let value = value.to_string();
        let end = value.len();
        entity.update(cx, |s, cx| {
            s.set_value(value, window, cx);
            // A multi-line field puts its caret at the start then, and what is typed next would
            // land in front of the text (an emoji picked, a mention completed, a draft reopened).
            s.set_selected_range(end..end, cx);
        });
    }
    if placeholder_changed {
        let placeholder = placeholder.clone();
        entity.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
    }
}

impl ZaloApp {
    /// A single-line text field bound to `value`. Edits dispatch `on_change(new_text)`; Enter
    /// dispatches `on_submit`. Render it with `Input::new(&entity)` (see `widgets::m3_text_field`).
    pub fn text_input(
        &self,
        key: impl Into<SharedString>,
        value: &str,
        options: InputOptions,
        on_change: impl Fn(String) -> Message + 'static,
        on_submit: Option<Message>,
        window: &mut Window,
        cx: &mut Context<ZaloApp>,
    ) -> Entity<InputState> {
        let key = key.into();
        let existing = self.inputs.single.borrow().get(&key).map(|s| s.entity.clone());
        let entity = match existing {
            Some(entity) => {
                let placeholder_changed = {
                    let mut map = self.inputs.single.borrow_mut();
                    let slot = map.get_mut(&key).expect("slot exists");
                    slot.on_change = Rc::new(on_change);
                    slot.on_submit = on_submit;
                    let changed = slot.placeholder != options.placeholder;
                    slot.placeholder = options.placeholder.clone();
                    changed
                };
                sync_field(&entity, value, &options.placeholder, placeholder_changed, window, cx);
                entity
            }
            None => {
                let initial = value.to_string();
                let opts = options.clone();
                let entity = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(opts.placeholder.clone())
                        .masked(opts.masked)
                        .default_value(initial)
                });
                let subscription = subscribe_field(&entity, key.clone(), false, cx);
                self.inputs.single.borrow_mut().insert(
                    key,
                    Slot {
                        entity: entity.clone(),
                        on_change: Rc::new(on_change),
                        on_submit,
                        placeholder: options.placeholder,
                        _subscription: subscription,
                    },
                );
                entity
            }
        };
        entity
    }

    /// A multi-line text field bound to `value` (the composer, notes). Same contract as
    /// [`Self::text_input`]; render it with `Textarea::new(&entity)`.
    pub fn text_area(
        &self,
        key: impl Into<SharedString>,
        value: &str,
        options: InputOptions,
        on_change: impl Fn(String) -> Message + 'static,
        on_submit: Option<Message>,
        window: &mut Window,
        cx: &mut Context<ZaloApp>,
    ) -> Entity<TextareaState> {
        let key = key.into();
        let existing = self.inputs.multi.borrow().get(&key).map(|s| s.entity.clone());
        match existing {
            Some(entity) => {
                let placeholder_changed = {
                    let mut map = self.inputs.multi.borrow_mut();
                    let slot = map.get_mut(&key).expect("slot exists");
                    slot.on_change = Rc::new(on_change);
                    slot.on_submit = on_submit;
                    let changed = slot.placeholder != options.placeholder;
                    slot.placeholder = options.placeholder.clone();
                    changed
                };
                sync_field(&entity, value, &options.placeholder, placeholder_changed, window, cx);
                entity
            }
            None => {
                let initial = value.to_string();
                let opts = options.clone();
                let entity = cx.new(|cx| {
                    let (min, max) = opts.auto_grow.unwrap_or((1, 6));
                    let end = initial.len();
                    let mut state = TextareaState::new(window, cx)
                        .auto_grow(min, max)
                        .submit_on_enter(opts.submit_on_enter)
                        .placeholder(opts.placeholder.clone())
                        .default_value(initial);
                    // As in `sync_field`: a draft is continued at its end.
                    state.set_selected_range(end..end, cx);
                    state
                });
                let subscription = subscribe_field(&entity, key.clone(), true, cx);
                self.inputs.multi.borrow_mut().insert(
                    key,
                    Slot {
                        entity: entity.clone(),
                        on_change: Rc::new(on_change),
                        on_submit,
                        placeholder: options.placeholder,
                        _subscription: subscription,
                    },
                );
                entity
            }
        }
    }
}
