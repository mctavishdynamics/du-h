//! The session at the screen: whether it is locked, and notices beside the
//! clock. Both need a window. It is never shown and has a thread of its own.

use std::io;
use std::ptr::null_mut;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    WTSFreeMemory, WTSQuerySessionInformationW, WTSRegisterSessionNotification, WTSSessionInfoEx,
    NOTIFY_FOR_THIS_SESSION, WTSINFOEXW, WTS_CURRENT_SESSION,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIN_BALLOONHIDE, NIN_BALLOONTIMEOUT, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, LoadIconW, RegisterClassW,
    IDI_APPLICATION, MSG, WM_APP, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_LOCK,
    WTS_SESSION_UNLOCK,
};

use super::{done, text};

const NOTICE: u32 = WM_APP + 1;

/// Who wants to know of the screen.
static WATCHING: Mutex<Vec<(u64, Sender<bool>)>> = Mutex::new(Vec::new());
/// What a click on the last notice does.
static CLICK: Mutex<Option<fn()>> = Mutex::new(None);

unsafe extern "system" fn receive(w: HWND, message: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match message {
        WM_WTSSESSION_CHANGE => {
            let locked = match a as u32 {
                WTS_SESSION_LOCK => true,
                WTS_SESSION_UNLOCK => false,
                _ => return 0,
            };
            if let Ok(all) = WATCHING.lock() {
                for (_, tell) in all.iter() {
                    let _ = tell.send(locked);
                }
            }
            0
        }
        NOTICE => {
            let what = b as u32 & 0xffff;
            if what == NIN_BALLOONUSERCLICK {
                if let Some(f) = CLICK.lock().ok().and_then(|c| *c) {
                    std::thread::spawn(f);
                }
            }
            if [NIN_BALLOONUSERCLICK, NIN_BALLOONTIMEOUT, NIN_BALLOONHIDE].contains(&what) {
                // SAFETY: the structure says its size and names our icon.
                unsafe { Shell_NotifyIconW(NIM_DELETE, &icon(w)) };
            }
            0
        }
        // SAFETY: the arguments are those of the system.
        _ => unsafe { DefWindowProcW(w, message, a, b) },
    }
}

fn icon(w: HWND) -> NOTIFYICONDATAW {
    // SAFETY: zeros are a valid structure.
    let mut n: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = w;
    n.uID = 1;
    n
}

/// The window, made at the first use, or why there is none.
fn window() -> io::Result<HWND> {
    static WINDOW: OnceLock<Result<isize, i32>> = OnceLock::new();
    let made = WINDOW.get_or_init(|| {
        let (tell, made) = channel();
        std::thread::spawn(move || {
            let class = text("DriveSession");
            // SAFETY: the class name outlives the window, which lives as
            // long as this thread, and this thread alone reads its messages.
            unsafe {
                let me = GetModuleHandleW(std::ptr::null());
                let mut c: WNDCLASSW = std::mem::zeroed();
                c.lpfnWndProc = Some(receive);
                c.hInstance = me;
                c.lpszClassName = class.as_ptr();
                RegisterClassW(&c);
                let (name, none) = (class.as_ptr(), null_mut());
                let w = CreateWindowExW(0, name, name, 0, 0, 0, 0, 0, none, none, me, none.cast());
                let e = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                let _ = tell.send(if w.is_null() { Err(e) } else { Ok(w as isize) });
                if w.is_null() {
                    return;
                }
                let mut m: MSG = std::mem::zeroed();
                while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                    DispatchMessageW(&m);
                }
            }
        });
        made.recv().unwrap_or(Err(0))
    });
    made.map(|w| w as HWND)
        .map_err(io::Error::from_raw_os_error)
}

/// Whether the screen of this session is locked, or nothing when Windows
/// does not say.
pub fn locked() -> Option<bool> {
    let (mut at, mut size) = (null_mut(), 0);
    // SAFETY: the structure is read only when the answer has its size, and
    // freed once.
    unsafe {
        let this = WTS_CURRENT_SESSION;
        done(WTSQuerySessionInformationW(
            null_mut(),
            this,
            WTSSessionInfoEx,
            &mut at,
            &mut size,
        ))
        .ok()?;
        let info = at.cast::<WTSINFOEXW>();
        let flags = (size as usize >= size_of::<WTSINFOEXW>() && (*info).Level == 1)
            .then(|| (*info).Data.WTSInfoExLevel1.SessionFlags);
        WTSFreeMemory(at.cast());
        match flags? {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        }
    }
}

/// Calls a function, from a thread of its own, whenever the screen locks or
/// opens, until the value goes.
pub struct Watch(u64);

impl Watch {
    pub fn new(tell: impl Fn(bool) + Send + 'static) -> io::Result<Self> {
        static NUMBER: Mutex<u64> = Mutex::new(0);
        static REGISTERED: OnceLock<bool> = OnceLock::new();
        let w = window()?;
        // SAFETY: the window lives as long as the process.
        let ours = REGISTERED.get_or_init(|| unsafe {
            WTSRegisterSessionNotification(w, NOTIFY_FOR_THIS_SESSION) != 0
        });
        if !ours {
            return Err(io::Error::other("Windows does not tell of this session"));
        }
        let number = {
            let mut n = NUMBER.lock().expect("number");
            *n += 1;
            *n
        };
        let (send, receive) = channel();
        std::thread::spawn(move || receive.iter().for_each(tell));
        WATCHING.lock().expect("watching").push((number, send));
        Ok(Self(number))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Ok(mut all) = WATCHING.lock() {
            all.retain(|(n, _)| *n != self.0);
        }
    }
}

/// Copies a text into a field, cut to its length.
fn fill(field: &mut [u16], s: &str) {
    let mut at = 0;
    for c in s.chars() {
        let mut two = [0; 2];
        let units = c.encode_utf16(&mut two);
        if at + units.len() >= field.len() {
            break;
        }
        field[at..at + units.len()].copy_from_slice(units);
        at += units.len();
    }
    field[at..].fill(0);
}

/// Shows a notice. `click` runs when the person clicks it.
pub fn notice(title: &str, body: &str, click: fn()) -> io::Result<()> {
    let mut n = icon(window()?);
    n.uFlags = NIF_INFO | NIF_ICON | NIF_TIP | NIF_MESSAGE;
    n.uCallbackMessage = NOTICE;
    n.dwInfoFlags = NIIF_INFO;
    fill(&mut n.szTip, "Drive");
    fill(&mut n.szInfoTitle, title);
    // Without a text there is no notice.
    fill(&mut n.szInfo, if body.is_empty() { " " } else { body });
    *CLICK.lock().expect("click") = Some(click);
    // SAFETY: the structure says its size; the icon is one of the system.
    unsafe {
        n.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        // The one before may still be there.
        Shell_NotifyIconW(NIM_DELETE, &n);
        done(Shell_NotifyIconW(NIM_ADD, &n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW;

    #[test]
    fn a_text_is_cut_between_letters() {
        let mut f = [7u16; 4];
        fill(&mut f, "ab\u{1f600}");
        assert_eq!(f, [97, 98, 0, 0]);
    }

    #[test]
    fn a_locked_session_is_told_until_nobody_asks() {
        println!("locked: {:?}", locked());
        let (send, seen) = channel();
        let watch = match Watch::new(move |l| {
            let _ = send.send(l);
        }) {
            Ok(w) => w,
            Err(e) => {
                assert!(crate::windows::is_wine(), "{e}");
                println!("skipped: {e}");
                return;
            }
        };
        let w = window().unwrap();
        // SAFETY: the window is ours; the messages carry no pointer.
        let send = |what: u32| unsafe { SendMessageW(w, WM_WTSSESSION_CHANGE, what as usize, 0) };
        for (what, is) in [(WTS_SESSION_LOCK, true), (WTS_SESSION_UNLOCK, false)] {
            send(what);
            assert_eq!(seen.recv_timeout(Duration::from_secs(5)), Ok(is));
        }
        drop(watch);
        send(WTS_SESSION_LOCK);
        assert!(seen.recv_timeout(Duration::from_millis(300)).is_err());
    }
}
