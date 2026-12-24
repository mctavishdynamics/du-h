//! The notices of a Linux session, over D-Bus.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use zbus::{Connection, Proxy, Variant};
use zruntime::block_on;

const SERVICE: &str = "org.freedesktop.Notifications";
const OBJECT: &str = "/org/freedesktop/Notifications";

/// The connection to the session, made with the first notice, and the
/// notices that a click can answer.
#[derive(Default)]
pub struct Desktop {
    bus: Mutex<Option<Connection>>,
    ours: Arc<Mutex<HashSet<u32>>>,
}

impl Desktop {
    pub fn send(&self, title: &str, text: &str) -> zbus::Result<()> {
        let bus = {
            let mut bus = self.bus.lock().expect("bus");
            match &*bus {
                Some(b) => b.clone(),
                None => {
                    let b = block_on(Connection::session())?;
                    let (listen, ours) = (b.clone(), self.ours.clone());
                    std::thread::spawn(move || block_on(clicks(&listen, &ours)));
                    bus.insert(b).clone()
                }
            }
        };
        // The text can hold a file name: it is no markup.
        let text = text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let hints = std::collections::HashMap::from([("desktop-entry", Variant::from("drive"))]);
        let sent = block_on(async {
            let p = Proxy::new(&bus, SERVICE, OBJECT, SERVICE).await?;
            p.call::<_, _, u32>(
                "Notify",
                &(
                    "Drive",
                    0u32,
                    "drive",
                    title,
                    text.as_str(),
                    &["default", "Show the transfers"][..],
                    hints,
                    -1i32,
                ),
            )
            .await
        });
        match sent {
            Ok(id) => {
                self.ours.lock().expect("notices").insert(id);
                Ok(())
            }
            Err(e) => {
                // The next notice looks for the session anew.
                *self.bus.lock().expect("bus") = None;
                Err(e)
            }
        }
    }
}

/// Opens the transfers when the person clicks a notice, until the session
/// ends.
async fn clicks(bus: &Connection, ours: &Mutex<HashSet<u32>>) {
    let Ok(proxy) = Proxy::new(bus, SERVICE, OBJECT, SERVICE).await else {
        return;
    };
    let Ok(mut signals) = proxy.receive_signal("ActionInvoked").await else {
        return;
    };
    while let Some(signal) = signals.next().await {
        let Ok((id, _)) = signal.body().deserialize::<(u32, String)>() else {
            continue;
        };
        if ours.lock().expect("notices").remove(&id) {
            super::show_transfers();
        }
    }
}

/// The command that starts the window in the session of the screen.
pub fn window(program: &Path) -> Command {
    let screen = ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some());
    if screen {
        return Command::new(program);
    }
    // The daemon started before the screen: the user manager knows it.
    let mut c = Command::new("systemd-run");
    c.args(["--user", "--collect", "--quiet"]).arg(program);
    c
}
