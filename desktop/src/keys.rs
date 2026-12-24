//! The keys of the window in one table: what binds them, what the list of
//! keys shows and what a menu shows beside an action.

use gpui::{App, KeyBinding, Keystroke, actions};

actions!(drive, [
    NextField, PreviousField, Search, Cancel, Back, Forward, Close, LockNow, ReadAgain, Larger, Smaller, FirstSize, NewFolder, UploadFiles, ShowKeys,
]);

/// The keys that work everywhere, with what they do.
fn everywhere() -> Vec<(&'static str, &'static str, KeyBinding)> {
    macro_rules! keys {
        ($($key:literal $action:expr, $words:literal;)*) => {
            vec![$(($key, $words, KeyBinding::new($key, $action, None))),*]
        };
    }
    keys! {
        "ctrl-f" Search, "Search the vault";
        "alt-left" Back, "Back to where you were";
        "alt-right" Forward, "Forward again";
        "f5" ReadAgain, "Read the vault again";
        "ctrl-shift-n" NewFolder, "Make a new folder here";
        "ctrl-u" UploadFiles, "Upload files into this folder";
        "ctrl-l" LockNow, "Lock this computer's drive";
        "escape" Cancel, "Close what is open on top";
        "tab" NextField, "To the next control";
        "shift-tab" PreviousField, "To the control before";
        "ctrl-+" Larger, "Larger text";
        "ctrl-=" Larger, "Larger text";
        "ctrl--" Smaller, "Smaller text";
        "ctrl-0" FirstSize, "Text at its first size";
        "ctrl-/" ShowKeys, "Show this list";
        "ctrl-w" Close, "Close the window; transfers go on";
        "ctrl-q" Close, "Close the window; transfers go on";
    }
}

/// What a key does while the list of files has the keyboard.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum InList {
    Open,
    Preview,
    Rename,
    Menu,
    Trash,
    Up,
    Undo,
    All,
    CopyPath,
}

const LIST: [(&str, InList, &str); 10] = [
    ("enter", InList::Open, "Open the folder, or a read-only copy of the file"),
    ("space", InList::Preview, "Show or hide the preview"),
    ("f2", InList::Rename, "Rename"),
    ("delete", InList::Trash, "Move to the trash"),
    ("ctrl-z", InList::Undo, "Take the last change back"),
    ("ctrl-a", InList::All, "Select everything"),
    ("ctrl-c", InList::CopyPath, "Copy the paths of what is selected"),
    ("backspace", InList::Up, "To the folder above"),
    ("shift-f10", InList::Menu, "Everything that can be done with it"),
    ("menu", InList::Menu, "Everything that can be done with it"),
];

#[cfg(debug_assertions)]
actions!(drive, [CountMe]);

pub fn bind(cx: &mut App) {
    cx.bind_keys(everywhere().into_iter().map(|k| k.2));
    // A test on a display presses it after others: once the map counts it,
    // the window has done what came before.
    #[cfg(debug_assertions)]
    cx.bind_keys([KeyBinding::new("ctrl-alt-shift-f12", CountMe, None)]);
}

pub fn in_list(k: &Keystroke) -> Option<InList> {
    LIST.iter().find(|(key, _, _)| {
        Keystroke::parse(key).is_ok_and(|want| want.key == k.key && want.modifiers == k.modifiers)
    }).map(|x| x.1)
}

/// The key as it stands on the keyboard.
pub fn shown(key: &str) -> String {
    let (mods, last) = match key.strip_suffix("-") { Some(m) => (m, "-"), None => key.rsplit_once('-').unwrap_or(("", key)) };
    let name = |s: &str| match s {
        "ctrl" => "Ctrl".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "escape" => "Esc".into(),
        s => { let mut c = s.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default() }
    };
    mods.split('-').filter(|m| !m.is_empty()).chain([last]).map(name).collect::<Vec<_>>().join("+")
}

/// The key of an action in the list, for a menu.
pub fn of(what: InList) -> String {
    LIST.iter().find(|x| x.1 == what).map(|x| shown(x.0)).unwrap_or_default()
}

/// Every key with what it does. Two keys for one thing share a line.
pub fn all() -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = Vec::new();
    let list = LIST.iter().map(|x| (x.0, x.2));
    for (key, words) in everywhere().iter().map(|k| (k.0, k.1)).chain(list) {
        match out.iter_mut().find(|x| x.1 == words) {
            Some(x) => x.0 += &format!(" or {}", shown(key)),
            None => out.push((shown(key), words)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_keys_is_made_from_the_bindings() {
        let all = all();
        for line in [("Ctrl+W or Ctrl+Q", "Close the window; transfers go on"), ("Ctrl+Shift+N", "Make a new folder here"),
            ("Shift+F10 or Menu", "Everything that can be done with it"), ("Alt+←", "Back to where you were")] {
            assert!(all.iter().any(|x| (x.0.as_str(), x.1) == line), "{line:?} in {all:?}");
        }
        assert_eq!(in_list(&Keystroke::parse("ctrl-a").unwrap()), Some(InList::All));
        assert_eq!(in_list(&Keystroke::parse("a").unwrap()), None);
    }
}
