//! Whether the desktop is dark or light. The window library doesn't report it on Linux, so
//! this asks the desktop portal, and follows changes.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::mpsc::channel;
use std::time::Duration;

use eframe::egui;
use futures_util::StreamExt;
use zbus::message::Type;
use zbus::{Connection, MatchRule, MessageStream, OwnedVariant, Variant};

const SERVICE: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.Settings";
const COLOR_SCHEME: (&str, &str) = ("org.freedesktop.appearance", "color-scheme");
const GTK_THEME: (&str, &str) = ("org.gnome.desktop.interface", "gtk-theme");

/// How long the first question may hold up the window, so that it doesn't open in the
/// wrong theme.
const FIRST_ANSWER: Duration = Duration::from_millis(200);

const UNKNOWN: u8 = 0;
const LIGHT: u8 = 1;
const DARK: u8 = 2;

#[derive(Clone, Default)]
pub struct System(Arc<AtomicU8>);

impl System {
    /// Asks, and listens on a thread until the app ends. Make only one.
    pub fn follow(ctx: &egui::Context) -> Self {
        let system = Self::default();
        let (store, ctx) = (system.clone(), ctx.clone());
        let (answered, first) = channel();
        std::thread::spawn(move || {
            // Without a session bus or portal it just stays unknown.
            let _ = zbus::block_on(async {
                let connection = Connection::session().await?;
                watch(&connection, |dark| {
                    if store.set(dark) {
                        ctx.request_repaint();
                    }
                    let _ = answered.send(()); // nobody waits any more after the first
                })
                .await
            });
        });
        let _ = first.recv_timeout(FIRST_ANSWER);
        system
    }

    /// `None` if it isn't known (yet).
    pub fn is_dark(&self) -> Option<bool> {
        match self.0.load(Relaxed) {
            LIGHT => Some(false),
            DARK => Some(true),
            _ => None,
        }
    }

    /// Returns whether that is news.
    pub fn set(&self, dark: Option<bool>) -> bool {
        let now = match dark {
            None => UNKNOWN,
            Some(false) => LIGHT,
            Some(true) => DARK,
        };
        self.0.swap(now, Relaxed) != now
    }
}

/// Reports the setting now and after each change, until the connection ends.
async fn watch(connection: &Connection, mut report: impl FnMut(Option<bool>)) -> zbus::Result<()> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(SERVICE)
        .interface(INTERFACE)
        .member("SettingChanged")
        .build()?;
    // Listen before asking, so that no change is missed.
    let mut changes = MessageStream::for_match_rule(rule, connection, None).await?;
    report(ask(connection).await);
    while let Some(change) = changes.next().await {
        let change = change?;
        let body = change.body();
        if let Ok((space, key, _)) = body.deserialize::<(String, String, OwnedVariant)>()
            && [COLOR_SCHEME, GTK_THEME].contains(&(space.as_str(), key.as_str()))
        {
            report(ask(connection).await);
        }
    }
    Ok(())
}

async fn ask(connection: &Connection) -> Option<bool> {
    let scheme = match read(connection, COLOR_SCHEME).await {
        Some(Variant::U32(scheme)) => Some(scheme),
        _ => None,
    };
    let gtk_theme = match read(connection, GTK_THEME).await {
        Some(Variant::Str(name)) => Some(name.to_string()),
        _ => None,
    };
    resolve(scheme, gtk_theme.as_deref())
}

async fn read(connection: &Connection, setting: (&str, &str)) -> Option<Variant<'static>> {
    let reply = connection
        .call_method(Some(SERVICE), PATH, Some(INTERFACE), "Read", &setting)
        .await
        .ok()?;
    let mut value = Variant::from(reply.body().deserialize::<OwnedVariant>().ok()?);
    // `Read` wraps its answer once more than needed. Older portals have only this one.
    while let Variant::Variant(inner) = value {
        value = *inner;
    }
    Some(value)
}

/// 1 is dark, 2 is light, 0 is "no preference". Desktops that only have a dark GTK theme,
/// such as Cinnamon, can report 0: then the name of the theme decides.
fn resolve(scheme: Option<u32>, gtk_theme: Option<&str>) -> Option<bool> {
    match scheme {
        Some(1) => Some(true),
        Some(2) => Some(false),
        _ => gtk_theme.map(|name| name.to_lowercase().contains("dark")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use zbus::connection::Builder;

    /// A bus of its own, so that the test doesn't depend on the desktop.
    struct Bus(Child, String);

    impl Bus {
        fn start() -> Self {
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon is needed for this test");
            let mut address = String::new();
            let out = child.stdout.take().unwrap();
            BufReader::new(out).read_line(&mut address).unwrap();
            Self(child, address.trim().into())
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Portal(Arc<AtomicU8>);

    #[zbus::interface(name = "org.freedesktop.portal.Settings")]
    impl Portal {
        fn read(&self, space: &str, key: &str) -> zbus::fdo::Result<Variant<'static>> {
            if (space, key) == COLOR_SCHEME {
                let scheme = Variant::U32(self.0.load(Relaxed).into());
                Ok(Variant::Variant(Box::new(scheme)))
            } else {
                Err(zbus::fdo::Error::Failed("unknown".into()))
            }
        }
    }

    #[test]
    fn follows_the_desktop() {
        let bus = Bus::start();
        let connect = || Builder::address(bus.1.as_str());
        let scheme = Arc::new(AtomicU8::new(1));
        let portal = connect()
            .name(SERVICE)
            .serve_at(PATH, Portal(scheme.clone()));
        let portal = zbus::block_on(portal.build()).unwrap();
        let ours = zbus::block_on(connect().build()).unwrap();
        let (sender, reports) = channel();
        std::thread::spawn(move || zbus::block_on(watch(&ours, |dark| sender.send(dark).unwrap())));
        let next = || reports.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(next(), Some(true));

        scheme.store(2, Relaxed);
        let change = (COLOR_SCHEME.0, COLOR_SCHEME.1, Variant::U32(2));
        zbus::block_on(portal.emit_signal(
            None::<&str>,
            PATH,
            INTERFACE,
            "SettingChanged",
            &change,
        ))
        .unwrap();
        assert_eq!(next(), Some(false));
    }

    #[test]
    fn the_gtk_theme_decides_without_a_preference() {
        assert_eq!(resolve(Some(1), Some("Adwaita")), Some(true));
        assert_eq!(resolve(Some(2), Some("Adwaita-dark")), Some(false));
        assert_eq!(resolve(Some(0), Some("Mint-Y-Dark")), Some(true));
        assert_eq!(resolve(None, Some("Adwaita")), Some(false));
        assert_eq!(resolve(None, None), None);
    }
}
