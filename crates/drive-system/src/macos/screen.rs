//! The lock of the screen. The window server knows whether it is locked, and
//! macOS tells every program of a change by a distributed notification.

use std::ffi::{c_char, c_void};
use std::io;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, Once};

type Ref = *const c_void;
type Callback = extern "C" fn(Ref, *mut c_void, Ref, Ref, Ref);

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: Ref;
    static kCFRunLoopDefaultMode: Ref;
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    fn CFRelease(of: Ref);
    fn CFNotificationCenterGetDistributedCenter() -> Ref;
    fn CFNotificationCenterAddObserver(
        center: Ref,
        observer: Ref,
        callback: Callback,
        name: Ref,
        object: Ref,
        behavior: isize,
    );
    fn CFRunLoopRunInMode(mode: Ref, seconds: f64, after_one: u8) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> Ref;
}

const UTF8: u32 = 0x0800_0100;
const AT_ONCE: isize = 4;

/// Who wants to know.
static WATCHING: Mutex<Vec<(u64, Sender<bool>)>> = Mutex::new(Vec::new());

/// Whether the screen of this session is locked, or nothing without a
/// session at a screen. The entry is there only while it is locked.
pub fn locked() -> Option<bool> {
    // SAFETY: what is copied or created here is released here, and the value
    // of the dictionary is only compared.
    unsafe {
        let session = CGSessionCopyCurrentDictionary();
        if session.is_null() {
            return None;
        }
        let name = c"CGSSessionScreenIsLocked".as_ptr();
        let key = CFStringCreateWithCString(std::ptr::null(), name, UTF8);
        let value = CFDictionaryGetValue(session, key);
        let yes = !value.is_null() && value == kCFBooleanTrue;
        CFRelease(key);
        CFRelease(session);
        Some(yes)
    }
}

fn tell(locked: bool) {
    if let Ok(all) = WATCHING.lock() {
        for (_, t) in all.iter() {
            let _ = t.send(locked);
        }
    }
}

extern "C" fn when_locked(_: Ref, _: *mut c_void, _: Ref, _: Ref, _: Ref) {
    tell(true);
}

extern "C" fn when_open(_: Ref, _: *mut c_void, _: Ref, _: Ref, _: Ref) {
    tell(false);
}

/// Listens on a thread of its own for as long as the process lives. The
/// thread also looks by itself, because a notification can be lost.
fn listen() {
    std::thread::spawn(|| {
        // SAFETY: the names live for ever, and the functions as well.
        unsafe {
            let center = CFNotificationCenterGetDistributedCenter();
            let names: [(_, Callback); 2] = [
                (c"com.apple.screenIsLocked", when_locked),
                (c"com.apple.screenIsUnlocked", when_open),
            ];
            for (name, f) in names {
                let name = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8);
                let mine = f as Ref;
                CFNotificationCenterAddObserver(center, mine, f, name, std::ptr::null(), AT_ONCE);
            }
        }
        let mut was = locked();
        loop {
            // SAFETY: it runs the loop of this thread.
            unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 5.0, 0) };
            let now = locked();
            if let Some(l) = now.filter(|_| now != was) {
                tell(l);
            }
            was = now;
        }
    });
}

/// Calls a function, from a thread of its own, whenever the screen locks or
/// opens, until the value goes. It can hear of one change twice.
pub struct Watch(u64);

impl Watch {
    pub fn new(tell: impl Fn(bool) + Send + 'static) -> io::Result<Self> {
        static LISTENS: Once = Once::new();
        static NUMBER: Mutex<u64> = Mutex::new(0);
        if locked().is_none() {
            return Err(io::Error::other("this session has no screen"));
        }
        LISTENS.call_once(listen);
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
