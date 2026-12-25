//! Whether the person asked the desktop for more contrast.

use futures_channel::mpsc::{UnboundedReceiver, unbounded};

/// What the desktop says now, and again with each change of it. On a system
/// that says nothing no value comes.
pub fn watch() -> UnboundedReceiver<bool> {
    let (tell, told) = unbounded();
    #[cfg(target_os = "linux")]
    std::thread::spawn(move || _ = listen(&tell));
    #[cfg(not(target_os = "linux"))]
    drop(tell);
    told
}

#[cfg(target_os = "linux")]
fn listen(tell: &futures_channel::mpsc::UnboundedSender<bool>) -> zbus::Result<()> {
    use zbus::zvariant::OwnedValue;
    const SPACE: &str = "org.freedesktop.appearance";
    let bus = zbus::blocking::Connection::session()?;
    let portal = zbus::blocking::Proxy::new(&bus, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings")?;
    // First the changes, so that none is lost between the two.
    let changes = portal.receive_signal("SettingChanged")?;
    // 1 is more contrast, 0 and what is unknown are none.
    let more = |v: OwnedValue| u32::try_from(v).is_ok_and(|n| n == 1);
    if let Ok(v) = portal.call::<_, _, OwnedValue>("ReadOne", &(SPACE, "contrast")) {
        _ = tell.unbounded_send(more(v));
    }
    for change in changes {
        let Ok((space, name, value)) = change.body().deserialize::<(String, String, OwnedValue)>() else { continue };
        if space == SPACE && name == "contrast" && tell.unbounded_send(more(value)).is_err() {
            return Ok(());
        }
    }
    Ok(())
}
