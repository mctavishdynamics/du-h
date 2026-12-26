//! drive-desktop: the window of the drive. It is a client of the per-user
//! daemon, which owns the keys, the journal and every transfer: closing
//! the window stops nothing, and the window holds no key.

// No console opens beside the window on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod contrast;
mod input;
mod keys;
mod map;
mod sound;
mod theme;
mod ui;

use std::borrow::Cow;

use gpui::{App, Bounds, WindowBounds, WindowOptions, point, prelude::*, px, size};

/// The icons as assets, drawn from the same paths as in the web client.
struct Icons;

impl gpui::AssetSource for Icons {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(ui::icon_path(path).map(|d| {
            let (d, look) = match d.strip_prefix('#') {
                Some(d) => (d, r#"fill="black""#),
                None => (d, r#"fill="none" stroke="black" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round""#),
            };
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="{d}" {look}/></svg>"#).into_bytes().into()
        }))
    }
    fn list(&self, _: &str) -> anyhow::Result<Vec<gpui::SharedString>> {
        Ok(Vec::new())
    }
}

fn main() {
    let paths = app::paths();
    // `--page transfers` is what a click on a notice of the daemon says.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let page = match &args[..] { [flag, page] if flag == "--page" => page.clone(), _ => String::new() };
    let app::Start::First(mut asked) = app::start(&paths.runtime, &page) else {
        // The window that runs already comes to the front.
        return;
    };
    let first = app::read(&paths.state);
    let kept = &first.shape;
    let (at, maximized) = (kept.bounds, kept.maximized);
    gpui_platform::application()
        .with_assets(Icons)
        .run(move |cx: &mut App| {
            cx.text_system()
                .add_fonts(vec![
                    Cow::Borrowed(include_bytes!("../assets/Inter-Regular.ttf")),
                    Cow::Borrowed(include_bytes!("../assets/Inter-SemiBold.ttf")),
                    Cow::Borrowed(include_bytes!("../assets/JetBrainsMono-Regular.ttf")),
                ])
                .expect("the bundled fonts");
            input::bind(cx);
            keys::bind(cx);
            // Where it was, while a screen still shows that place.
            let bounds = at.map(|[x, y, w, h]| Bounds::new(point(px(x), px(y)), size(px(w), px(h))))
                .filter(|b| cx.displays().iter().any(|d| d.bounds().contains(&b.center())))
                .unwrap_or_else(|| Bounds::centered(None, size(px(1180.), px(760.)), cx));
            let options = WindowOptions {
                window_bounds: Some(if maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) }),
                window_min_size: Some(size(px(560.), px(400.))),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Drive".into()),
                    ..Default::default()
                }),
                app_id: Some("drive".into()),
                ..Default::default()
            };
            let opening =
                cx.open_window(options, |window, cx| cx.new(|cx| app::Drive::new(first, window, cx)));
            cx.spawn(async move |cx| {
                let window = match opening.await {
                    Ok(w) => w,
                    Err(e) => {
                        eprintln!("the window did not open: {e}");
                        return cx.update(|cx| cx.quit());
                    }
                };
                let _ = window.update(cx, |drive, _, cx| drive.open_page(&page, cx));
                let mut contrast = contrast::watch();
                cx.spawn(async move |cx| {
                    while let Ok(more) = contrast.recv().await {
                        if theme::set_contrast(more) {
                            let _ = window.update(cx, |_, _, cx| cx.notify());
                        }
                    }
                }).detach();
                while let Ok(page) = asked.recv().await {
                    let _ = window.update(cx, |drive, window, cx| {
                        window.activate_window();
                        drive.open_page(&page, cx);
                    });
                }
            })
            .detach();
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            cx.activate(true);
        });
}
