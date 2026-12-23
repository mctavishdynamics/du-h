//! drive-desktop: the window of the drive. It is a client of the per-user
//! daemon, which owns the keys, the journal and every transfer: closing
//! the window stops nothing, and the window holds no key.

mod app;
mod input;
mod theme;
mod ui;

use std::borrow::Cow;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};

/// The icons as assets, drawn from the same paths as in the web client.
struct Icons;

impl gpui::AssetSource for Icons {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(ui::icon_path(path).map(|d| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="{d}" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
            )
            .into_bytes()
            .into()
        }))
    }
    fn list(&self, _: &str) -> anyhow::Result<Vec<gpui::SharedString>> {
        Ok(Vec::new())
    }
}

fn main() {
    gpui_platform::application()
        .with_assets(Icons)
        .run(|cx: &mut App| {
            cx.text_system()
                .add_fonts(vec![
                    Cow::Borrowed(include_bytes!("../assets/Inter-Regular.ttf")),
                    Cow::Borrowed(include_bytes!("../assets/Inter-SemiBold.ttf")),
                    Cow::Borrowed(include_bytes!("../assets/JetBrainsMono-Regular.ttf")),
                ])
                .expect("the bundled fonts");
            input::bind(cx);
            app::bind(cx);
            let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(560.), px(400.))),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Drive".into()),
                    ..Default::default()
                }),
                app_id: Some("drive".into()),
                ..Default::default()
            };
            let opening =
                cx.open_window(options, |window, cx| cx.new(|cx| app::Drive::new(window, cx)));
            cx.spawn(async move |cx| {
                if let Err(e) = opening.await {
                    eprintln!("the window did not open: {e}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            cx.activate(true);
        });
}
