//! Where the controls are, for tests: they press "undo" and not a point of
//! the screen. A build for people has none of this, since the list names
//! what the window shows.

use gpui::{ElementId, SharedString, Stateful, Div};

/// Marks a control with its identifier and its name.
#[cfg(not(debug_assertions))]
pub fn spot(d: Stateful<Div>, _: impl Into<ElementId>, _: impl Into<SharedString>) -> Stateful<Div> {
    d
}

/// The same for one that may be off for now.
#[cfg(not(debug_assertions))]
pub fn spot_if(d: Stateful<Div>, _: impl Into<ElementId>, _: impl Into<SharedString>, _: bool) -> Stateful<Div> {
    d
}

#[cfg(not(debug_assertions))]
pub fn end() -> Option<Stateful<Div>> {
    None
}

#[cfg(debug_assertions)]
pub use on::*;

#[cfg(debug_assertions)]
mod on {
    use std::cell::RefCell;

    use gpui::{Bounds, Pixels, canvas, prelude::*};
    use serde_json::json;

    use super::*;

    #[derive(Clone)]
    pub struct Spot {
        pub id: String,
        pub label: String,
        pub at: Bounds<Pixels>,
        /// It answers a press now.
        pub on: bool,
    }

    thread_local! {
        /// Those of the frame that is being drawn, and of the last whole one.
        static SPOTS: RefCell<(Vec<Spot>, Vec<Spot>)> = const { RefCell::new((Vec::new(), Vec::new())) };
        static COUNTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static WRITTEN: RefCell<String> = const { RefCell::new(String::new()) };
    }

    fn file() -> Option<std::ffi::OsString> {
        std::env::var_os("DRIVE_UI_MAP")
    }

    pub fn spot(d: Stateful<Div>, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
        spot_if(d, id, label, true)
    }

    pub fn spot_if(d: Stateful<Div>, id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
        if !cfg!(test) && file().is_none() {
            return d;
        }
        let (id, label) = (id.into().to_string(), label.into().to_string());
        d.child(canvas(
            move |bounds, window, _| {
                // Only the part in view: what is scrolled away is not there.
                let at = bounds.intersect(&window.content_mask().bounds);
                if at.size.width > gpui::px(1.) && at.size.height > gpui::px(1.) {
                    SPOTS.with_borrow_mut(|s| s.0.push(Spot { id, label, at, on }));
                }
            },
            |_, _, _, _| (),
        ).absolute().inset_0())
    }

    /// Counts a key of a test, for the next frame.
    pub fn count() {
        COUNTED.set(COUNTED.get() + 1);
    }

    /// The last element of a frame: what was marked is now what shows.
    pub fn end() -> Option<impl IntoElement> {
        Some(canvas(|_, _, _| (), |_, _, window, _| {
            SPOTS.with_borrow_mut(|s| {
                s.1 = std::mem::take(&mut s.0);
                let Some(path) = file() else { return };
                // Without decorations of its own the content is all of it.
                let whole = window.bounds();
                let list: Vec<_> = s.1.iter().map(|x| json!({"id": x.id, "label": x.label, "on": x.on,
                    "x": f32::from(x.at.origin.x), "y": f32::from(x.at.origin.y),
                    "w": f32::from(x.at.size.width), "h": f32::from(x.at.size.height)})).collect();
                let text = json!({"counted": COUNTED.get(), "left": f32::from(whole.origin.x), "top": f32::from(whole.origin.y), "width": f32::from(whole.size.width), "height": f32::from(whole.size.height), "controls": list}).to_string();
                WRITTEN.with_borrow_mut(|w| {
                    if *w != text {
                        let part = std::path::Path::new(&path).with_extension("part");
                        if std::fs::write(&part, &text).and_then(|_| std::fs::rename(&part, &path)).is_ok() {
                            *w = text;
                        }
                    }
                });
            });
        }).size_0())
    }

    #[cfg(test)]
    pub fn all() -> Vec<Spot> {
        SPOTS.with_borrow(|s| s.1.clone())
    }
}
