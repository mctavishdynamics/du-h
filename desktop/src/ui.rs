//! Small shared parts: icons, buttons, the evidence strip and wording.

use gpui::{
    App, ClickEvent, ElementId, Hsla, PathBuilder, Rems, Role, SharedString, Stateful,
    Window, canvas, div, point, prelude::*, px, svg,
};
use serde_json::Value;

use crate::map;
use crate::theme::{self, Theme};

/// The text of a window at its first size, in pixels. The root of every
/// length: one step of [`em`].
pub const BASE: f32 = 13.;

/// A length that grows with the text: `n` pixels at the first size.
pub fn em(n: f32) -> Rems {
    gpui::rems(n / BASE)
}

/// The drawing of an icon in a box of 16 by 16. One that starts with a hash
/// is filled, the others are thin lines.
pub fn icon_path(name: &str) -> Option<&'static str> {
    Some(match name {
        "folder" => "#M1.5 4v8.5a1 1 0 0 0 1 1h11a1 1 0 0 0 1-1v-7a1 1 0 0 0-1-1H8L6.500 3H2.500a1 1 0 0 0-1 1z",
        "folder-line" => "M1.5 4v8.5a1 1 0 0 0 1 1h11a1 1 0 0 0 1-1v-7a1 1 0 0 0-1-1H8L6.500 3H2.500a1 1 0 0 0-1 1z",
        "new-folder" => "M1.5 4v8.5a1 1 0 0 0 1 1h11a1 1 0 0 0 1-1v-7a1 1 0 0 0-1-1H8L6.500 3H2.500a1 1 0 0 0-1 1zM8 7v4M6 9h4",
        "file" => "M3.500 1.500h6l3 3v10h-9zM9.500 1.500v3h3",
        "doc" => "M3.500 1.500h6l3 3v10h-9zM9.500 1.500v3h3M5.500 7.500h5M5.500 9.500h5M5.500 11.500h3",
        "text" => "M3.500 1.500h6l3 3v10h-9zM9.500 1.500v3h3M5.500 7.500h5M5.500 10h3",
        "sheet" => "M3.500 1.500h6l3 3v10h-9zM9.500 1.500v3h3M5.500 7.500h5v4.500h-5zM5.500 9.750h5M8 7.500v4.500",
        "image" => "M2.500 2.500h11a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1M2 11.500l3.500-3.500 2.800 2.800 2-2 3.700 3.200M10.500 4.700a1 1 0 1 0 0 2 1 1 0 0 0 0-2",
        "video" => "M2.500 2.500h11a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1M6.500 5.500l4 2.500-4 2.500z",
        "audio" => "M2.500 7v2M5.250 4.500v7M8 2.500v11M10.750 5v6M13.500 7v2",
        "archive" => "M1.500 3h13v3h-13zM2.500 6v7.500h11V6M6.500 8.500h3",
        "upload" => "M8 10.500v-8M4.500 5.700 8 2.200l3.500 3.500M2.500 13.500h11",
        "download" => "M8 2v8M4.500 6.800 8 10.300l3.500-3.500M2.500 13.500h11",
        "list" => "M2 3.500h12M2 8h12M2 12.500h12",
        "grid" => "M2.500 2.500h4v4h-4zM9.500 2.500h4v4h-4zM2.500 9.500h4v4h-4zM9.500 9.500h4v4h-4z",
        "plus" => "M8 3v10M3 8h10",
        "trash" => "M2.500 4.500h11M6 4.500v-2h4v2M4 4.500l.6 9h6.800l.6-9M6.800 7v4M9.200 7v4",
        "recent" => "M8 14.500A6.500 6.500 0 1 0 8 1.500a6.500 6.500 0 0 0 0 13M8 4.500V8l2.500 1.500",
        "people" => "M6 3a2.500 2.500 0 1 0 0 5 2.500 2.500 0 0 0 0-5M1.500 13.500c0-2.500 1.800-4 4.500-4s4.500 1.500 4.500 4M10.500 3.200a2.500 2.500 0 0 1 0 4.600M12.300 9.900c1.400.5 2.200 1.700 2.200 3.600",
        "transfers" => "M5 13V3M2.5 5.5 5 3l2.5 2.5M11 3v10M8.5 10.5 11 13l2.5-2.5",
        "link" => "M6.800 9.200a2.500 2.500 0 0 0 3.500 0l2.600-2.600a2.500 2.500 0 0 0-3.500-3.500L8.300 4.200M9.200 6.800a2.500 2.500 0 0 0-3.500 0L3.100 9.400a2.500 2.500 0 0 0 3.500 3.500l1.100-1.100",
        "devices" => "M2 3h9v7H2zM4 12.5h4M12 6h2.5v7.5H11V11",
        "settings" => "M1.500 4.500h7M12.500 4.500h2M1.500 11.500h2M7.500 11.500h7M10.500 2.500a2 2 0 1 0 0 4 2 2 0 0 0 0-4M5.500 9.500a2 2 0 1 0 0 4 2 2 0 0 0 0-4",
        "storage" => "M2.500 4c0-1 2.500-1.800 5.500-1.800s5.500.8 5.500 1.800-2.500 1.800-5.500 1.800S2.500 5 2.500 4M2.500 4v8c0 1 2.500 1.800 5.500 1.800s5.500-.8 5.500-1.800V4M2.500 8c0 1 2.500 1.800 5.500 1.800s5.500-.8 5.500-1.800",
        "help" => "M8 14.500A6.500 6.500 0 1 0 8 1.500a6.500 6.500 0 0 0 0 13M6 6.200c0-1.100.9-1.900 2-1.900s2 .8 2 1.900c0 1.400-2 1.500-2 3M8 11.500v.1",
        "vault" => "M2.500 2.500h11v10h-11zM4.500 12.500V14M11.500 12.500V14M8 5a2.500 2.500 0 1 0 0 5 2.500 2.500 0 0 0 0-5M8 7.500h.01",
        "next" => "M6 4l4 4-4 4",
        "right" => "M6 3.500 10.500 8 6 12.500",
        "left" => "M10 3.500 5.500 8 10 12.500",
        "down" => "M3.500 6 8 10.500 12.500 6",
        "lock" => "M4 7.500h8a1 1 0 0 1 1 1V13a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V8.500a1 1 0 0 1 1-1M5.500 7.500V5a2.500 2.500 0 0 1 5 0v2.500",
        "check" => "M3 8.500l3.200 3.200L13 4.800",
        "close" => "M3.500 3.500l9 9M12.500 3.500l-9 9",
        "pause" => "M5.500 3v10M10.500 3v10",
        "play" => "#M5 3l7.500 5L5 13z",
        "loud" => "M2.500 6v4H5l3.500 3V3L5 6zM11 5.500a3.500 3.500 0 0 1 0 5M12.800 3.500a6.200 6.200 0 0 1 0 9",
        "mute" => "M2.500 6v4H5l3.500 3V3L5 6zM11 6l3.500 4M14.500 6 11 10",
        "full" => "M2.500 6V2.500H6M10 2.500h3.500V6M13.500 10v3.500H10M6 13.500H2.500V10",
        "shrink" => "M6 2.500V6H2.500M13.500 6H10V2.500M10 13.500V10h3.500M2.500 10H6v3.500",
        "eye" => "M1.500 8S4 3.500 8 3.500 14.500 8 14.500 8 12 12.500 8 12.500 1.500 8 1.500 8M8 9.800a1.800 1.800 0 1 0 0-3.600 1.800 1.800 0 0 0 0 3.600",
        "eye-off" => "M1.500 8S4 3.500 8 3.500 14.500 8 14.500 8 12 12.500 8 12.500 1.500 8 1.500 8M2.500 13.500 13.500 2.500",
        "more" => "M3.500 8h.01M8 8h.01M12.500 8h.01M3.500 7.500h.01M8 7.500h.01M12.500 7.500h.01M3.500 8.500h.01M8 8.500h.01M12.500 8.500h.01",
        "sort" => "M2.500 4h11M2.500 8h7M2.500 12h3.500",
        "search" => "M7 2.500a4.500 4.500 0 1 0 0 9 4.500 4.500 0 0 0 0-9M10.500 10.500l3 3",
        "copy" => "M5.500 5.500h8v8h-8zM10.500 5.500v-3h-8v8h3",
        "pen" => "M2.500 13.500l.7-3.200 7.600-7.600 2.500 2.500-7.600 7.600z",
        "move" => "M6.500 12.500h-5v-9H6l1.500 1.500h7v2.500M9 11h5.500M12.300 8.700l2.300 2.300-2.300 2.300",
        "open" => "M9 2.500h4.500V7M13.500 2.500 7.500 8.500M11.500 9.500v3c0 .6-.4 1-1 1h-7c-.6 0-1-.4-1-1v-7c0-.6.4-1 1-1h3",
        "warn" => "M8 2 14.500 13.500h-13zM8 6.500V10M8 11.900v.1",
        _ => return None,
    })
}

/// The icon of an item by its kind, or by the end of its name.
pub fn kind_icon(e: &Value) -> &'static str {
    if e["kind"] == "folder" {
        return "folder";
    }
    let name = text(e, "name").to_lowercase();
    match name.rsplit_once('.').map_or("", |x| x.1) {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "heif" | "avif" | "tif" | "tiff" | "bmp" | "svg" | "raw" | "dng" | "cr2" | "nef" | "arw" => "image",
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" | "mts" | "m2ts" | "3gp" | "wmv" | "flv" | "vob" | "mpg" | "mpeg" => "video",
        "mp3" | "flac" | "wav" | "ogg" | "oga" | "opus" | "m4a" | "m4b" | "aac" | "aif" | "aiff" | "aifc" | "wma" | "mka" => "audio",
        "xlsx" | "xls" | "ods" | "csv" | "tsv" | "numbers" => "sheet",
        "zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" | "bz2" | "tgz" => "archive",
        "txt" | "md" | "log" | "json" | "toml" | "yaml" | "yml" | "xml" | "html" => "text",
        "pdf" | "doc" | "docx" | "odt" | "rtf" | "pages" | "epub" => "doc",
        _ => "file",
    }
}

/// What a kind of item is called.
pub fn kind_word(e: &Value) -> &'static str {
    match kind_icon(e) {
        "folder" => "Folder",
        "image" => "Picture",
        "video" => "Video",
        "audio" => "Audio",
        "sheet" => "Spreadsheet",
        "archive" => "Archive",
        "text" => "Text",
        "doc" => "Document",
        _ => "File",
    }
}

pub fn icon(name: &'static str, color: Hsla) -> impl IntoElement {
    svg().path(name).size(em(16.)).flex_none().text_color(color)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Plain,
    Primary,
    Danger,
    Quiet,
}

/// A button with a role, a name, keyboard focus and a visible focus ring.
pub fn button(
    t: Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Kind,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    let label: SharedString = label.into();
    let base = frame(t, id, label.clone(), kind, enabled, on_click);
    base.child(label)
}

pub fn icon_button(
    t: Theme,
    id: impl Into<ElementId>,
    name: &'static str,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    let label: SharedString = label.into();
    frame(t, id, label.clone(), Kind::Quiet, true, on_click)
        .tooltip(tip(label))
        .w(em(28.))
        .px(em(0.))
        .child(icon(name, t.text))
}

/// A key of one icon, as wide as it is high.
/// While it cannot be pressed, the caller says why in place of its name.
pub fn square(
    t: Theme,
    id: impl Into<ElementId>,
    name: &'static str,
    label: impl Into<SharedString>,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    let label: SharedString = label.into();
    frame(t, id, label.clone(), Kind::Plain, enabled, on_click)
        .when(enabled, |d| d.tooltip(tip(label)))
        .w(em(28.))
        .px(em(0.))
        .child(icon(name, t.ink))
}

/// A button without its content: a raised key, or for Quiet a flat one that
/// only the pointer and the keyboard make visible.
pub fn frame(
    t: Theme,
    id: impl Into<ElementId>,
    label: SharedString,
    kind: Kind,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    let id = id.into();
    let flat = kind == Kind::Quiet;
    map::spot_if(div().id(id.clone()), id, label.clone(), enabled)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(em(8.))
        .h(em(28.))
        .px(em(12.))
        .rounded(em(4.))
        .border_1()
        .whitespace_nowrap()
        .map(|d| match kind {
            Kind::Quiet => d.border_color(gpui::transparent_black()).text_color(t.text),
            _ => d.border_color(t.edge).shadow(theme::raised()).text_color(if kind == Kind::Danger { t.danger_ink } else { t.ink })
                .bg(if kind == Kind::Primary { t.main() } else { t.face() }),
        })
        .when(!enabled, |d| d.opacity(0.45))
        .when(enabled, |d| {
            d.tab_index(0)
                .cursor_pointer()
                .hover(move |s| match kind {
                    Kind::Quiet => s.bg(theme::white(0.09)),
                    Kind::Primary => s.bg(t.main_hover()),
                    _ => s.bg(t.face_hover()),
                })
                .active(move |s| if flat { s.bg(theme::black(0.12)) } else {
                    s.bg(t.pressed()).shadow(vec![gpui::BoxShadow::new(px(0.), px(2.), theme::black(0.28)).blur_radius(px(2.)).inset()])
                })
                .focus_visible(move |s| if flat { ring(s, t.text) } else { around(s, t.text) })
                .on_click(on_click)
        })
}

/// Where the keyboard is: two pixels at the edge of a control, of which its
/// border is the first. Inside, so that no list cuts it off.
pub fn ring<S: Styled>(s: S, color: Hsla) -> S {
    s.border_color(color).shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), color).spread_radius(px(2.)).inset()])
}

/// The same around a raised key, which keeps its edge.
pub fn around<S: Styled>(s: S, color: Hsla) -> S {
    let mut all = vec![gpui::BoxShadow::new(px(0.), px(0.), color).spread_radius(px(2.))];
    all.extend(theme::raised().into_iter().take(1));
    s.shadow(all)
}

/// A small round lamp in the colour of what it says.
pub fn lamp(color: Hsla) -> gpui::Div {
    div().size(em(8.)).flex_none().rounded_full().bg(color).shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), color.opacity(0.5)).blur_radius(px(6.))])
}

/// How far something is: a light bar in a sunk one.
pub fn meter(t: Theme, part: f32, color: Option<Hsla>) -> gpui::Div {
    div().h(em(6.)).rounded(em(4.)).bg(gpui::rgb(0x434343)).overflow_hidden().shadow(vec![theme::sunk()])
        .child(div().h_full().rounded(em(4.)).w(gpui::relative(part.clamp(0., 1.)))
            .map(|d| match color { Some(c) => d.bg(c), None => d.bg(theme::pour((t.soft, gpui::rgb(0xc4c4c4).into()))) }))
}

/// A few words beside the pointer.
struct Tip(SharedString);

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let t = Theme::now();
        div().pt(em(6.)).pl(em(8.)).child(
            div().max_w(em(320.)).px(em(8.)).py(em(4.)).rounded(em(4.)).border_1().border_color(t.edge).bg(t.float()).shadow(theme::floats())
                .font_family("Inter").text_size(em(12.)).line_height(em(18.)).text_color(t.text).child(self.0.clone()),
        )
    }
}

pub fn tip(words: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let words = words.into();
    move |_, cx| cx.new(|_| Tip(words.clone())).into()
}

/// Why a button cannot be used now, on hover and for assistive technology.
pub fn unless(d: Stateful<gpui::Div>, enabled: bool, why: &'static str) -> Stateful<gpui::Div> {
    d.when(!enabled, |d| d.aria_description(why).tooltip(tip(why)))
}

/// A box to tick with its words beside it.
pub fn check(
    t: Theme,
    id: &'static str,
    label: impl Into<SharedString>,
    on: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    let label = label.into();
    tick(t, id, label.clone(), on, on_click).child(div().flex_1().min_w(em(0.)).child(label))
}

/// One of several choices, of which one holds: a round mark.
pub fn choice(
    t: Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    let label = label.into();
    marked(t, id, label.clone(), on, true, on_click).role(Role::RadioButton).child(div().flex_1().min_w(em(0.)).child(label))
}

/// The box alone; only assistive technology reads the label.
pub fn tick(
    t: Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    marked(t, id, label, on, false, on_click)
}

fn marked(
    t: Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    round: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    let (id, label) = (id.into(), label.into());
    map::spot(div().id(id.clone()), id, label.clone())
        .role(Role::CheckBox)
        .aria_label(label)
        .aria_toggled(if on { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
        .flex()
        .items_center()
        .gap(em(8.))
        .py(em(3.))
        .rounded(em(4.))
        .border_1()
        .border_color(gpui::transparent_black())
        .tab_index(0)
        .cursor_pointer()
        .focus_visible(move |s| ring(s, t.text))
        .on_click(on_click)
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(em(16.))
                .rounded(em(if round { 8. } else { 4. }))
                .border_1()
                .border_color(t.edge)
                .map(|d| if on && !round { d.bg(t.main()).child(icon("check", t.ink)) } else { d.bg(t.well).shadow(vec![theme::sunk()]) })
                .when(on && round, |d| d.child(lamp(t.text))),
        )
}

// -- evidence -------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub enum Mark {
    Filled,
    Hollow,
    Pending,
    Failed,
}

impl Mark {
    pub fn word(self) -> &'static str {
        match self {
            Mark::Filled => "yes",
            Mark::Hollow => "no",
            Mark::Pending => "pending",
            Mark::Failed => "failed",
        }
    }
}

#[derive(Clone)]
pub struct Flag {
    pub name: &'static str,
    pub mark: Mark,
    pub text: String,
}

/// The outline of each flag in a 12 by 12 box: a square, a circle, a
/// diamond, a triangle, a hexagon and a bar.
const SHAPES: [&[(f32, f32)]; 6] = [
    &[(1.5, 1.5), (10.5, 1.5), (10.5, 10.5), (1.5, 10.5)],
    &[],
    &[(6., 0.8), (11.2, 6.), (6., 11.2), (0.8, 6.)],
    &[(6., 1.), (11., 10.5), (1., 10.5)],
    &[(3.5, 1.), (8.5, 1.), (11.5, 6.), (8.5, 11.), (3.5, 11.), (0.5, 6.)],
    &[(1., 3.), (11., 3.), (11., 9.), (1., 9.)],
];

pub fn glyph(t: Theme, index: usize, mark: Mark, full: bool, side: f32) -> impl IntoElement {
    let color = match mark {
        Mark::Failed => t.failure,
        Mark::Pending => t.pending,
        Mark::Filled if full => t.text,
        Mark::Filled => t.mark,
        Mark::Hollow => t.mark.opacity(0.75),
    };
    let solid = matches!(mark, Mark::Filled | Mark::Failed);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let k = f32::from(bounds.size.width) / 12.;
            let at = |x: f32, y: f32| bounds.origin + point(px(x * k), px(y * k));
            let mut path = if solid { PathBuilder::fill() } else { PathBuilder::stroke(px(k.max(1.) * 1.2)) };
            if index == 1 {
                let r = point(px(5. * k), px(5. * k));
                path.move_to(at(1., 6.));
                path.arc_to(r, px(0.), false, true, at(11., 6.));
                path.arc_to(r, px(0.), false, true, at(1., 6.));
            } else {
                for (i, (x, y)) in SHAPES[index].iter().enumerate() {
                    if i == 0 { path.move_to(at(*x, *y)) } else { path.line_to(at(*x, *y)) }
                }
            }
            path.close();
            if let Ok(p) = path.build() {
                window.paint_path(p, color);
            }
        },
    )
    .size(em(side))
    .flex_none()
}

pub fn strip(t: Theme, flags: &[Flag], full: bool) -> impl IntoElement {
    div().flex().items_center().gap(em(3.)).children(
        flags
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let words = format!("{}: {}. {}", f.name, f.mark.word(), f.text);
                div().id(("mark", i)).flex_none().tooltip(tip(words)).child(glyph(t, i, f.mark, full, if full { 13. } else { 10. }))
            }),
    )
}

// -- wording ------------------------------------------------------------------------------

/// A time to go, roughly.
pub fn lasts(seconds: u64) -> String {
    match seconds {
        0..=59 => "under a minute".into(),
        60..=5399 => plural((seconds as usize).div_ceil(60), "minute"),
        _ => plural((seconds as usize).div_ceil(3600), "hour"),
    }
}

pub fn size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1024.;
    for unit in ["KiB", "MiB", "GiB"] {
        // 1023.9 is not shown as 1024 of the smaller unit, as in the web app.
        if v < 1023.5 {
            return if v >= 100. { format!("{v:.0} {unit}") } else { format!("{v:.1} {unit}") };
        }
        v /= 1024.;
    }
    format!("{v:.1} TiB")
}

/// The seconds of this computer's clock since 1970.
pub fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

pub fn time(seconds: i64) -> String {
    let at = jiff::Timestamp::from_second(seconds).ok().filter(|_| seconds > 0);
    let here = at.map(|t| t.to_zoned(jiff::tz::TimeZone::system()));
    here.map_or(String::new(), |t| t.strftime("%-d %b %Y, %H:%M").to_string())
}

/// How long ago it was, or how soon it is.
pub fn ago(seconds: i64) -> String {
    let d = now() - seconds;
    match d {
        i64::MIN..=-86400 => format!("in {}", plural((-d / 86400) as usize, "day")),
        -86399..=-3600 => format!("in {} h", -d / 3600),
        -3599..=-60 => format!("in {} min", -d / 60),
        -59..60 => "just now".into(),
        60..3600 => format!("{} min ago", d / 60),
        3600..86400 => format!("{} h ago", d / 3600),
        _ => format!("{} ago", plural((d / 86400) as usize, "day")),
    }
}

pub fn when(seconds: i64) -> String {
    format!("{} ({})", time(seconds), ago(seconds))
}

pub fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// "1 file is" or "3 files are".
pub fn are(n: usize, one: &str) -> String {
    format!("{} {}", plural(n, one), if n == 1 { "is" } else { "are" })
}

pub fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

/// The first letter in upper case, as a sentence.
pub fn sentence(s: &str) -> String {
    let s = s.strip_prefix("the service refused: ").unwrap_or(s);
    // "the service: badRequest: why" is for programs up to the reason.
    let s = s.strip_prefix("the service: ").map_or(s, |r| match r.split_once(": ") {
        Some((code, why)) if code.chars().all(char::is_alphanumeric) => why,
        _ => r,
    });
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_next_to_a_unit_takes_the_larger_one() {
        assert_eq!(size((1 << 40) - 1), "1.0 TiB");
        assert_eq!(size(1023 << 30), "1023 GiB");
        assert_eq!(size(1536), "1.5 KiB");
    }

    #[test]
    fn a_time_is_that_of_this_computer() {
        let date = |at: i64| {
            let out = std::process::Command::new("date")
                .env("LC_ALL", "C")
                .args(["-d", &format!("@{at}"), "+%-d %b %Y, %H:%M"])
                .output();
            String::from_utf8(out.unwrap().stdout).unwrap().trim().to_string()
        };
        // In winter and in summer.
        for at in [1_736_000_000, 1_751_500_000] {
            assert_eq!(time(at), date(at));
        }
        assert_eq!(time(0), "");
    }

    #[test]
    fn a_time_to_come_is_told_in_its_own_unit() {
        let now = now() + 30;
        assert_eq!(ago(now + 5 * 60), "in 5 min");
        assert_eq!(ago(now + 7 * 3600), "in 7 h");
        assert_eq!(ago(now + 5 * 86400), "in 5 days");
    }
}
