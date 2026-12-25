//! The theme of spec/design/Theme.pi by role: one middle grey for day and
//! night, and darker surfaces when the system asks for more contrast.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{Background, BoxShadow, Hsla, linear_color_stop, linear_gradient, px, rgb};

static CONTRAST: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
pub struct Theme {
    /// The dark line between panels.
    pub seam: Hsla,
    /// Columns, details and pages.
    pub panel: Hsla,
    pub stripe: Hsla,
    /// Behind a preview and its tiles.
    pub stage: Hsla,
    pub hover: Hsla,
    bar: (Hsla, Hsla),
    heading: (Hsla, Hsla),
    strip: (Hsla, Hsla),
    chosen: (Hsla, Hsla),
    /// A folder on the way to the open one.
    pub way: Hsla,
    /// A field, and the ground of a progress bar.
    pub well: Hsla,
    face: (Hsla, Hsla),
    face_hover: (Hsla, Hsla),
    main: (Hsla, Hsla),
    main_hover: (Hsla, Hsla),
    pressed: (Hsla, Hsla),
    pub edge: Hsla,
    pub ink: Hsla,
    pub danger_ink: Hsla,
    pub text: Hsla,
    /// Secondary text on every surface.
    pub soft: Hsla,
    /// Labels on the panel and its stripes only.
    pub dim: Hsla,
    /// Icons at rest.
    pub mark: Hsla,
    pub pending: Hsla,
    pub failure: Hsla,
    pub warning: Hsla,
}

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// From the upper colour down to the lower one.
pub fn pour((top, bottom): (Hsla, Hsla)) -> Background {
    linear_gradient(180., linear_color_stop(top, 0.), linear_color_stop(bottom, 1.))
}

pub fn white(part: f32) -> Hsla {
    gpui::white().opacity(part)
}

pub fn black(part: f32) -> Hsla {
    gpui::black().opacity(part)
}

/// The system asks for more contrast, or no longer does. True when that is
/// news.
pub fn set_contrast(on: bool) -> bool {
    CONTRAST.swap(on, Ordering::Relaxed) != on
}

impl Theme {
    pub fn now() -> Self {
        let usual = Self {
            seam: c(0x3b3b3b),
            panel: c(0x626262),
            stripe: c(0x5f5f5f),
            stage: c(0x6b6b6b),
            hover: c(0x6a6a6a),
            bar: (c(0x6b6b6b), c(0x5b5b5b)),
            heading: (c(0x6d6d6d), c(0x636363)),
            strip: (c(0x4b4b4b), c(0x535353)),
            chosen: (c(0x444444), c(0x4a4a4a)),
            way: c(0x565656),
            well: c(0x4b4b4b),
            face: (c(0xcecece), c(0xaaaaaa)),
            face_hover: (c(0xdcdcdc), c(0xb7b7b7)),
            main: (c(0xf6f6f6), c(0xd2d2d2)),
            main_hover: (c(0xffffff), c(0xe0e0e0)),
            pressed: (c(0xa6a6a6), c(0xb2b2b2)),
            edge: c(0x383838),
            ink: c(0x161616),
            danger_ink: c(0x7a0c0c),
            text: c(0xffffff),
            soft: c(0xf6f6f6),
            dim: c(0xdedede),
            mark: c(0xcdcdcd),
            pending: c(0xffc65c),
            failure: c(0xffb8b0),
            warning: c(0xecbdf8),
        };
        if !CONTRAST.load(Ordering::Relaxed) {
            return usual;
        }
        Self {
            seam: c(0x111111),
            panel: c(0x505050),
            stripe: c(0x4c4c4c),
            stage: c(0x585858),
            hover: c(0x606060),
            bar: (c(0x585858), c(0x4a4a4a)),
            heading: (c(0x5a5a5a), c(0x505050)),
            strip: (c(0x2a2a2a), c(0x3a3a3a)),
            chosen: (c(0x1c1c1c), c(0x1c1c1c)),
            way: c(0x343434),
            well: c(0x1f1f1f),
            edge: c(0x000000),
            soft: c(0xffffff),
            dim: c(0xffffff),
            mark: c(0xffffff),
            ..usual
        }
    }

    pub fn bar(&self) -> Background {
        pour(self.bar)
    }
    pub fn heading(&self) -> Background {
        pour(self.heading)
    }
    pub fn strip(&self) -> Background {
        pour(self.strip)
    }
    pub fn chosen(&self) -> Background {
        pour(self.chosen)
    }
    pub fn face(&self) -> Background {
        pour(self.face)
    }
    pub fn face_hover(&self) -> Background {
        pour(self.face_hover)
    }
    pub fn main(&self) -> Background {
        pour(self.main)
    }
    pub fn main_hover(&self) -> Background {
        pour(self.main_hover)
    }
    pub fn pressed(&self) -> Background {
        pour(self.pressed)
    }
    /// What floats over the content: a message, a look into a tab.
    pub fn float(&self) -> Background {
        pour((c(0x696969), c(0x5f5f5f)))
    }
}

/// The lit upper edge of a panel.
pub fn lit() -> BoxShadow {
    BoxShadow::new(px(0.), px(1.), white(0.15)).inset()
}

/// What a sunk surface has at its upper edge.
pub fn sunk() -> BoxShadow {
    BoxShadow::new(px(0.), px(1.), black(0.3)).blur_radius(px(2.)).inset()
}

/// A key: a lit upper edge below its dark one, and a short shadow.
pub fn raised() -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(2.), white(0.7)).inset(),
        BoxShadow::new(px(0.), px(1.), black(0.32)).blur_radius(px(3.)),
    ]
}

pub fn floats() -> Vec<BoxShadow> {
    vec![
        lit(),
        BoxShadow::new(px(0.), px(10.), black(0.42)).blur_radius(px(28.)),
        BoxShadow::new(px(0.), px(2.), black(0.3)).blur_radius(px(6.)),
    ]
}
