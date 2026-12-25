//! Notifications on the desktop. A click on one opens the window, on the chat it is about.

use tokio::sync::broadcast;

use crate::backend::BackendEvent;
use crate::models::ThreadRef;

/// Nobody reads more than this of a notification, and Windows shows none that is a few times longer.
const LONGEST_TEXT: usize = 400;

/// Shows a notification, if the desktop does so. A click on it opens the window, on `chat` if there
/// is one.
#[cfg(not(test))]
pub fn show(title: &str, body: &str, chat: Option<ThreadRef>, event_tx: &broadcast::Sender<BackendEvent>) {
    let event_tx = event_tx.clone();
    desktop::show(shorten(title), shorten(body), move || {
        let _ = event_tx.send(BackendEvent::NotificationClicked { chat: chat.clone() });
    });
}

#[cfg(test)]
thread_local! {
    /// Title, text and chat of the notifications a test would have shown.
    pub static SHOWN: std::cell::RefCell<Vec<(String, String, Option<ThreadRef>)>> = Default::default();
}

#[cfg(test)]
pub fn show(title: &str, body: &str, chat: Option<ThreadRef>, _: &broadcast::Sender<BackendEvent>) {
    SHOWN.with_borrow_mut(|shown| shown.push((shorten(title), shorten(body), chat)));
}

fn shorten(text: &str) -> String {
    match text.char_indices().nth(LONGEST_TEXT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// The app's icon as a file, which is how a notification takes it.
#[cfg(any(windows, target_os = "linux"))]
#[cfg_attr(test, allow(dead_code))]
fn icon() -> Option<&'static std::path::Path> {
    static FILE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let write = || {
        let file = crate::backend::settings_store::resolve_app_root_dir().join("notification.png");
        std::fs::write(&file, include_bytes!("../../icons/icon.png")).is_ok().then_some(file)
    };
    FILE.get_or_init(write).as_deref()
}

/// The notification service of a Linux desktop, reached over D-Bus. Its notifications may be listed
/// for hours after they were shown, so one connection waits for the clicks on all of them.
#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod desktop {
    use std::collections::{HashMap, VecDeque};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use futures_util::StreamExt as _;
    use zbus::message::Type;
    use zbus::zvariant::Value;
    use zbus::{Connection, MatchRule, Message, MessageStream};

    /// The name of the service, and of its interface.
    const SERVICE: &str = "org.freedesktop.Notifications";
    const OBJECT: &str = "/org/freedesktop/Notifications";
    /// Without its name, as D-Bus services are asked for. It may have to start first.
    const ANSWERS_WITHIN: Duration = Duration::from_secs(25);
    /// How many notifications can still be clicked. The desktop may list more.
    const CLICKABLE: usize = 100;

    pub fn show(title: String, body: String, on_click: impl Fn() + Send + 'static) {
        tokio::spawn(async move {
            let shown = async { service().await?.notify(&title, &body, Box::new(on_click)).await };
            if let Err(err) = shown.await {
                tracing::debug!("The desktop didn't show a notification: {err}");
            }
        });
    }

    struct Service {
        bus: Connection,
        /// Whether it reads the text as markup, and tells of clicks.
        markup: bool,
        actions: bool,
        shown: Arc<Mutex<Shown>>,
        /// Ends when the connection does.
        clicks: tokio::task::JoinHandle<()>,
    }

    /// The service to use now.
    async fn service() -> zbus::Result<Arc<Service>> {
        static SERVICE: tokio::sync::Mutex<Option<Arc<Service>>> = tokio::sync::Mutex::const_new(None);
        let mut service = SERVICE.lock().await;
        if let Some(service) = service.as_ref().filter(|service| !service.clicks.is_finished()) {
            return Ok(Arc::clone(service));
        }
        let connected = Arc::new(Service::connect().await?);
        *service = Some(Arc::clone(&connected));
        Ok(connected)
    }

    impl Service {
        async fn connect() -> zbus::Result<Self> {
            let bus = zbus::connection::Builder::session()?.method_timeout(ANSWERS_WITHIN).build().await?;
            let reply = bus.call_method(Some(SERVICE), OBJECT, Some(SERVICE), "GetCapabilities", &()).await?;
            let capabilities: Vec<String> = reply.body().deserialize()?;
            let can = |what: &str| capabilities.iter().any(|capability| capability == what);

            let clicked = MatchRule::builder().msg_type(Type::Signal).interface(SERVICE)?.member("ActionInvoked")?;
            let mut clicked = MessageStream::for_match_rule(clicked.build(), &bus, None).await?;
            let shown = Arc::<Mutex<Shown>>::default();
            let clickable = Arc::clone(&shown);
            let clicks = tokio::spawn(async move {
                while let Some(Ok(signal)) = clicked.next().await {
                    let Ok((id, _action)) = signal.body().deserialize::<(u32, String)>() else { continue };
                    let on_click = lock(&clickable).take(&sender(&signal), id);
                    if let Some(on_click) = on_click {
                        on_click();
                    }
                }
            });
            Ok(Self { bus, markup: can("body-markup"), actions: can("actions"), shown, clicks })
        }

        async fn notify(&self, title: &str, body: &str, on_click: OnClick) -> zbus::Result<()> {
            let icon = super::icon().and_then(|file| file.to_str()).unwrap_or("");
            let body = if self.markup { escape(body) } else { body.to_string() };
            // A click on the notification itself; a desktop that can't tell of it shows a dialog
            // instead.
            let actions = if self.actions { vec!["default", "Open"] } else { Vec::new() };
            // packaging/linux/zalom3ui.desktop: the name, the icon and the user's settings for it.
            let hints = HashMap::from([("desktop-entry", Value::from("zalom3ui"))]);
            let notification = ("Zalỏ", 0u32, icon, title, body, actions, hints, -1i32);
            let reply = self.bus.call_method(Some(SERVICE), OBJECT, Some(SERVICE), "Notify", &notification).await?;
            let id = reply.body().deserialize()?;
            lock(&self.shown).add(sender(&reply), id, on_click);
            Ok(())
        }
    }

    impl Drop for Service {
        fn drop(&mut self) {
            self.clicks.abort();
        }
    }

    fn lock(shown: &Mutex<Shown>) -> std::sync::MutexGuard<'_, Shown> {
        shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The address of who sent `message`.
    fn sender(message: &Message) -> String {
        message.header().sender().map(ToString::to_string).unwrap_or_default()
    }

    /// `text` as markup.
    fn escape(text: &str) -> String {
        text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    }

    type OnClick = Box<dyn Fn() + Send>;

    /// What a click on a notification does, for the latest ones. They are known by their id and who
    /// gave it out: when the service is started again, it counts from 1 again.
    #[derive(Default)]
    struct Shown(VecDeque<(String, u32, OnClick)>);

    impl Shown {
        fn add(&mut self, service: String, id: u32, on_click: OnClick) {
            if self.0.len() == CLICKABLE {
                self.0.pop_front();
            }
            self.0.push_back((service, id, on_click));
        }

        fn take(&mut self, service: &str, id: u32) -> Option<OnClick> {
            let at = self.0.iter().position(|(by, its_id, _)| by == service && *its_id == id)?;
            self.0.remove(at).map(|(.., on_click)| on_click)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_click_is_told_apart_from_those_on_other_notifications() {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut shown = Shown::default();
            for id in 1..=CLICKABLE as u32 + 1 {
                let tx = tx.clone();
                shown.add(":1.7".to_string(), id, Box::new(move || tx.send(id).unwrap()));
            }
            // Another app's, or from before the service was started again.
            assert!(shown.take(":1.7", 1000).is_none());
            assert!(shown.take(":1.8", 5).is_none());
            // Too long ago.
            assert!(shown.take(":1.7", 1).is_none());

            shown.take(":1.7", 5).unwrap()();
            assert_eq!(rx.try_recv(), Ok(5));
            assert!(shown.take(":1.7", 5).is_none());
        }

        #[test]
        fn a_message_is_no_markup() {
            assert_eq!(escape("I <3 you & <b>me</b>"), "I &lt;3 you &amp; &lt;b&gt;me&lt;/b&gt;");
        }
    }
}

#[cfg(all(windows, not(test)))]
mod desktop {
    use tauri_winrt_notification::Toast;

    pub fn show(title: String, body: String, on_click: impl Fn() + Send + 'static) {
        tokio::task::spawn_blocking(move || {
            let app_id = app_id().unwrap_or(Toast::POWERSHELL_APP_ID);
            let clicked = move |_| {
                on_click();
                Ok(())
            };
            // The app has a sound of its own.
            let toast = Toast::new(app_id).title(&title).text1(&body).sound(None).on_activated(clicked);
            if let Err(err) = toast.show() {
                tracing::debug!("Windows didn't show a notification: {err}");
            }
        });
    }

    /// The id under which Windows knows the name and picture to put on this app's notifications. Those
    /// of an app without one have to pass for PowerShell's.
    fn app_id() -> Option<&'static str> {
        const APP_ID: &str = "com.zalom3ui.windows";
        static REGISTERED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let register = || -> std::io::Result<()> {
            let path = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
            let current_user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
            let (key, _) = current_user.create_subkey(path)?;
            key.set_value("DisplayName", &"Zalỏ")?;
            // It works without the picture, too.
            if let Some(icon) = super::icon() {
                key.set_value("IconUri", &icon.as_os_str())?;
            }
            Ok(())
        };
        let registered = REGISTERED.get_or_init(|| match register() {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!("Couldn't register the app's name for notifications: {err}");
                false
            }
        });
        registered.then_some(APP_ID)
    }
}

#[cfg(not(any(windows, target_os = "linux", test)))]
mod desktop {
    pub fn show(title: String, body: String, _on_click: impl Fn() + Send + 'static) {
        tokio::task::spawn_blocking(move || {
            let _ = notify_rust::Notification::new().appname("Zalỏ").summary(&title).body(&body).show();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_message_is_cut_short() {
        assert_eq!(shorten("Đi ăn không?"), "Đi ăn không?");
        let long = "ă".repeat(LONGEST_TEXT);
        assert_eq!(shorten(&long), long);
        assert_eq!(shorten(&format!("{long}ăă")), format!("{long}…"));
    }
}
