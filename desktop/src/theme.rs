//! The theme of spec/design/Theme.pi by role, for light and dark.

use gpui::{Hsla, WindowAppearance, rgb};

#[derive(Clone, Copy)]
pub struct Theme {
    pub background: Hsla,
    pub surface: Hsla,
    pub sunken: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub text_2: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub stored: Hsla,
    pub committed: Hsla,
    pub recoverable: Hsla,
    pub verified: Hsla,
    pub backed_up: Hsla,
    pub preview: Hsla,
    pub pending: Hsla,
    pub failure: Hsla,
    pub warning: Hsla,
}

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

impl Theme {
    pub fn of(appearance: WindowAppearance) -> Self {
        // For pictures of a build under development.
        #[cfg(debug_assertions)]
        let appearance = if std::env::var_os("DRIVE_DARK").is_some() { WindowAppearance::Dark } else { appearance };
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self {
                background: c(0x161615),
                surface: c(0x1e1e1c),
                sunken: c(0x121211),
                border: c(0x34342f),
                text: c(0xececE8),
                text_2: c(0xa3a39b),
                accent: c(0x7a9bf0),
                on_accent: c(0x121211),
                stored: c(0xa0a7b4),
                committed: c(0x7a9bf0),
                recoverable: c(0x3dbcbe),
                verified: c(0x6cc070),
                backed_up: c(0x9dc270),
                preview: c(0xab9bdc),
                pending: c(0xe0a44a),
                failure: c(0xf1807c),
                warning: c(0xd58be6),
            },
            _ => Self {
                background: c(0xf7f7f5),
                surface: c(0xffffff),
                sunken: c(0xefefec),
                border: c(0xd9d9d4),
                text: c(0x1c1c1a),
                text_2: c(0x5e5e58),
                accent: c(0x2f5bd3),
                on_accent: c(0xffffff),
                stored: c(0x6b7280),
                committed: c(0x2f5bd3),
                recoverable: c(0x0b7577),
                verified: c(0x2e7d32),
                backed_up: c(0x4e6e2e),
                preview: c(0x7c6bb0),
                pending: c(0x80510e),
                failure: c(0xb71c1c),
                warning: c(0x8e24aa),
            },
        }
    }

    pub fn hover(&self) -> Hsla {
        self.text.opacity(0.05)
    }
    pub fn press(&self) -> Hsla {
        self.text.opacity(0.10)
    }
    pub fn selected(&self) -> Hsla {
        self.accent.opacity(0.14)
    }
}
