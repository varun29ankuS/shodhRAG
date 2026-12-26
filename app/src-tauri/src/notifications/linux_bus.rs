//! Linux: `org.freedesktop.Notifications` on the session bus (the Desktop
//! Notifications Specification).
//!
//! What works differs per desktop, so the server is asked
//! (`GetCapabilities`): with `actions` a click opens Shodh and the buttons are
//! shown; without it the notification is title and body only. Every server
//! replaces (`replaces_id`) and takes back (`CloseNotification`). The server
//! does not say whether the user turned Shodh's notifications off.
//!
//! Clicks reach only the program that runs; a notification that outlived a
//! crash does nothing when it is clicked. On Wayland the compositor decides
//! whether a click may bring the window to the front.
//!
//! Without a session bus the plugin is tried, as on any other system.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::AppHandle;
use zbus::blocking::{connection, Connection, MessageIterator};
use zbus::message::{Message, Type};
use zbus::zvariant::Value;
use zbus::MatchRule;

use super::center::payload;
use super::{lock, Deliver, Plain, Toast};

const SERVER: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// Longest wait for the server's answer; it is usually there in milliseconds.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);

/// The name of the desktop entry the packages install (`Shodh.desktop`): the
/// desktop takes the app's name, icon and the user's settings from it.
const DESKTOP_ENTRY: &str = "Shodh";

/// The action a server names for a click on the notification itself.
const DEFAULT_ACTION: &str = "default";

/// Shodh's notifications on this desktop.
pub struct Bus {
    app: AppHandle,
    plain: Plain,
    server: Mutex<Option<Server>>,
}

impl Bus {
    pub fn new(app: &AppHandle) -> Self {
        Self {
            app: app.clone(),
            plain: Plain(app.clone()),
            server: Mutex::new(None),
        }
    }

    /// Runs `ask` with the connection, opened when there is none; `None`
    /// without a server to connect to.
    fn with_server<T>(&self, ask: impl FnOnce(&Server) -> T) -> Option<T> {
        let mut server = lock(&self.server);
        if server.is_none() {
            match Server::connect(&self.app) {
                Ok(connected) => *server = Some(connected),
                Err(e) => {
                    tracing::debug!(target: "shodh::notify", error = %e, "no notification server")
                }
            }
        }
        server.as_ref().map(ask)
    }
}

impl Deliver for Bus {
    fn show(&self, toast: &Toast<'_>) -> Result<(), String> {
        match self.with_server(|server| server.notify(toast)) {
            Some(Ok(())) => Ok(()),
            Some(Err(e)) => {
                // Connected anew next time: the bus may be gone.
                if let Some(server) = lock(&self.server).take() {
                    // Its listener ends with it; a dead one is closed already.
                    let _ = server.bus.close();
                }
                Err(e.to_string())
            }
            None => self.plain.show(toast),
        }
    }

    fn buttons(&self) -> bool {
        self.with_server(|server| server.actions).unwrap_or(false)
    }

    fn withdraw(&self, keys: &[String]) {
        let server = lock(&self.server);
        let Some(server) = server.as_ref() else {
            return;
        };
        for id in lock(&server.shown).take(keys) {
            // One the user closed is not there any more: an error, and as wanted.
            if let Err(e) = server.call("CloseNotification", &id) {
                tracing::debug!(target: "shodh::notify", error = %e, "a notification was not taken back");
            }
        }
    }
}

struct Server {
    bus: Connection,
    /// Clicks and buttons work.
    actions: bool,
    /// The body is read as markup.
    markup: bool,
    shown: Arc<Mutex<Shown>>,
}

impl Server {
    fn connect(app: &AppHandle) -> zbus::Result<Self> {
        let bus = connection::Builder::session()?
            .method_timeout(ANSWER_LIMIT)
            .build()?;
        let mut server = Self {
            bus,
            actions: false,
            markup: false,
            shown: Arc::default(),
        };
        let capabilities: Vec<String> =
            server.call("GetCapabilities", &())?.body().deserialize()?;
        let has = |name: &str| capabilities.iter().any(|c| c == name);
        server.markup = has("body-markup");
        server.actions = has("actions") && server.listen(app);
        Ok(server)
    }

    fn call<B: serde::Serialize + zbus::zvariant::DynamicType>(
        &self,
        method: &str,
        body: &B,
    ) -> zbus::Result<Message> {
        self.bus
            .call_method(Some(SERVER), PATH, Some(SERVER), method, body)
    }

    /// Takes the clicks on a thread of its own, until the connection closes.
    /// Whether they arrive.
    fn listen(&self, app: &AppHandle) -> bool {
        let signals = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(SERVER)
            .and_then(|rule| rule.interface(SERVER))
            .and_then(|rule| rule.path(PATH))
            .and_then(|rule| MessageIterator::for_match_rule(rule.build(), &self.bus, None));
        let signals = match signals {
            Ok(signals) => signals,
            Err(e) => {
                tracing::warn!(target: "shodh::notify", error = %e, "clicks on notifications cannot reach Shodh; they show text only");
                return false;
            }
        };
        let app = app.clone();
        let shown = self.shown.clone();
        std::thread::Builder::new()
            .name("notification-clicks".to_string())
            .spawn(move || {
                for signal in signals {
                    let Ok(signal) = signal else {
                        return;
                    };
                    if let Some(text) = clicked(&signal, &shown) {
                        super::pressed(&app, &text);
                    }
                }
            })
            .is_ok()
    }

    fn notify(&self, toast: &Toast<'_>) -> zbus::Result<()> {
        let mut actions = Vec::new();
        if self.actions {
            actions.extend([DEFAULT_ACTION, "Open"]);
            for action in toast.actions {
                actions.extend([action.id(), action.label()]);
            }
        }
        let body = if self.markup {
            escape(toast.body)
        } else {
            toast.body.to_string()
        };
        let hints = HashMap::from([("desktop-entry", Value::from(DESKTOP_ENTRY))]);
        // Held until the id is known: a click can come before that.
        let mut shown = lock(&self.shown);
        let reply = self.call(
            "Notify",
            &(
                "Shodh",
                shown.id_of(toast.key).unwrap_or(0),
                DESKTOP_ENTRY,
                toast.title,
                body.as_str(),
                actions,
                hints,
                // The server's own time on screen.
                -1i32,
            ),
        )?;
        let id: u32 = reply.body().deserialize()?;
        shown.put(id, sender(&reply), toast.key);
        Ok(())
    }
}

/// The program a message is from (its unique name on the bus).
fn sender(message: &Message) -> String {
    message
        .header()
        .sender()
        .map(ToString::to_string)
        .unwrap_or_default()
}

/// The payload of a click on one of the notifications of `shown`.
fn clicked(signal: &Message, shown: &Mutex<Shown>) -> Option<String> {
    let header = signal.header();
    match header.member()?.as_str() {
        "ActionInvoked" => {
            let (id, action): (u32, String) = signal.body().deserialize().ok()?;
            let key = lock(shown).remove(id, &sender(signal))?;
            let button = (action != DEFAULT_ACTION).then_some(action.as_str());
            Some(payload(&key, button))
        }
        "NotificationClosed" => {
            let (id, _reason): (u32, u32) = signal.body().deserialize().ok()?;
            lock(shown).remove(id, &sender(signal));
            None
        }
        _ => None,
    }
}

/// The notifications on screen: the server's id of each, the server that gave
/// it (a restarted one counts from 1 again, for every program) and its key.
#[derive(Debug, Default)]
struct Shown(HashMap<u32, (String, String)>);

impl Shown {
    fn put(&mut self, id: u32, server: String, key: &str) {
        self.0.retain(|_, (_, shown)| shown != key);
        self.0.insert(id, (server, key.to_string()));
    }

    fn id_of(&self, key: &str) -> Option<u32> {
        self.0
            .iter()
            .find_map(|(id, (_, shown))| (shown == key).then_some(*id))
    }

    /// The key of `id`, if `server` gave it. Answered or closed: not on
    /// screen any more.
    fn remove(&mut self, id: u32, server: &str) -> Option<String> {
        if self.0.get(&id)?.0 != server {
            return None;
        }
        self.0.remove(&id).map(|(_, key)| key)
    }

    /// The ids of `keys`, which are not on screen any more.
    fn take(&mut self, keys: &[String]) -> Vec<u32> {
        let ids: Vec<u32> = keys.iter().filter_map(|key| self.id_of(key)).collect();
        self.0.retain(|id, _| !ids.contains(id));
        ids
    }
}

/// `text` in a body the server reads as markup.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_is_not_read_as_markup() {
        assert_eq!(escape("R&D <b>&lt;"), "R&amp;D &lt;b&gt;&amp;lt;");
    }

    #[test]
    fn ids_belong_to_the_server_that_gave_them() {
        let mut shown = Shown::default();
        shown.put(7, ":1.5".into(), "a");
        assert_eq!(shown.id_of("a"), Some(7));
        assert_eq!(shown.remove(7, ":1.9"), None, "another server's 7");
        assert_eq!(shown.remove(7, ":1.5"), Some("a".into()));
        assert_eq!(shown.remove(7, ":1.5"), None, "answered once");

        shown.put(1, ":1.5".into(), "a");
        shown.put(2, ":1.5".into(), "a");
        shown.put(3, ":1.5".into(), "b");
        assert_eq!(shown.take(&["a".into(), "c".into()]), [2]);
        assert_eq!(shown.id_of("b"), Some(3));
    }

    #[test]
    fn a_click_hands_back_the_key_and_the_button() {
        let shown = Mutex::new(Shown::default());
        let signal = |member: &str, id: u32, action: &str| {
            Message::signal(PATH, SERVER, member)
                .unwrap()
                .build(&(id, action))
                .unwrap()
        };
        // A message that was not sent has no sender.
        lock(&shown).put(1, String::new(), "0123456789abcdef");
        assert_eq!(clicked(&signal("ActivationToken", 1, "t"), &shown), None);
        assert_eq!(
            clicked(&signal("ActionInvoked", 1, "done"), &shown).as_deref(),
            Some("0123456789abcdef:done")
        );
        lock(&shown).put(2, String::new(), "0123456789abcdef");
        assert_eq!(
            clicked(&signal("ActionInvoked", 2, "default"), &shown).as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(
            clicked(&signal("ActionInvoked", 9, "default"), &shown),
            None
        );
    }
}
