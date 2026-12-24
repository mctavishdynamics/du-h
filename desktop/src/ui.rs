//! Small shared parts: icons, buttons, the evidence strip and wording.

use gpui::{
    App, ClickEvent, ElementId, FontWeight, Hsla, PathBuilder, Rems, Role, SharedString, Stateful,
    Window, canvas, div, point, prelude::*, px, svg,
};
use serde_json::Value;

use crate::map;
use crate::theme::Theme;

/// The text of a window at its first size, in pixels. The root of every
/// length: one step of [`em`].
pub const BASE: f32 = 13.;

/// A length that grows with the text: `n` pixels at the first size.
pub fn em(n: f32) -> Rems {
    gpui::rems(n / BASE)
}

pub fn icon_path(name: &str) -> Option<&'static str> {
    Some(match name {
        "folder" => "M1.8 4.2c0-.7.5-1.2 1.2-1.2h3l1.6 1.8H13c.7 0 1.2.5 1.2 1.2v6c0 .7-.5 1.2-1.2 1.2H3c-.7 0-1.2-.5-1.2-1.2z",
        "file" => "M4 1.8h5l3.4 3.4v8c0 .6-.4 1-1 1H4.6c-.6 0-1-.4-1-1V2.8zM9 1.8v3.4h3.4",
        "upload" => "M8 10.5V2.5M4.8 5.5 8 2.3l3.2 3.2M2.5 10.5v2c0 .6.4 1 1 1h9c.6 0 1-.4 1-1v-2",
        "download" => "M8 2.5v8M4.8 7.5 8 10.7l3.2-3.2M2.5 10.5v2c0 .6.4 1 1 1h9c.6 0 1-.4 1-1v-2",
        "list" => "M2.5 4h11M2.5 8h11M2.5 12h11",
        "grid" => "M2.5 2.5h4.5V7H2.5zM9 2.5h4.5V7H9zM2.5 9h4.5v4.5H2.5zM9 9h4.5v4.5H9z",
        "plus" => "M8 3v10M3 8h10",
        "trash" => "M2.5 4h11M6 4V2.5h4V4M4 4l.7 9.5h6.6L12 4M6.5 6.5V11M9.5 6.5V11",
        "recent" => "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12M8 4.500V8l2.500 1.500",
        "transfers" => "M5 13V3M2.5 5.5 5 3l2.5 2.5M11 3v10M8.5 10.5 11 13l2.5-2.5",
        "devices" => "M2 3h9v7H2zM4 12.5h4M12 6h2.5v7.5H11V11",
        "settings" => "M8 10.2A2.2 2.2 0 1 0 8 5.8a2.200 2.200 0 0 0 0 4.4M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.400 1.400M11.200 11.200l1.400 1.400M12.600 3.400l-1.400 1.400M4.800 11.200l-1.400 1.400",
        "storage" => "M2.500 4c0-1 2.500-1.800 5.500-1.800s5.500.8 5.500 1.800-2.500 1.800-5.500 1.800S2.500 5 2.500 4M2.500 4v8c0 1 2.500 1.800 5.500 1.800s5.500-.8 5.500-1.800V4M2.500 8c0 1 2.500 1.800 5.500 1.800s5.500-.8 5.500-1.800",
        "vault" => "M2.500 2.500h11v10h-11zM4.500 12.500V14M11.500 12.500V14M8 5a2.500 2.500 0 1 0 0 5 2.500 2.500 0 0 0 0-5M8 7.500h.01",
        "right" => "M6 3.500 10.500 8 6 12.500",
        "left" => "M10 3.500 5.500 8 10 12.500",
        "down" => "M3.500 6 8 10.500 12.500 6",
        "lock" => "M3.500 7h9v6.500h-9zM5.500 7V5a2.500 2.500 0 0 1 5 0v2",
        "check" => "M3 8.500l3.200 3.200L13 4.800",
        "close" => "M3.500 3.500l9 9M12.500 3.500l-9 9",
        "pause" => "M5.500 3v10M10.500 3v10",
        "play" => "M5 3l7.500 5L5 13z",
        "eye" => "M1.5 8s2.4-4.500 6.500-4.500S14.500 8 14.500 8s-2.400 4.500-6.500 4.500S1.500 8 1.500 8M8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4",
        "eye-off" => "M1.5 8s2.4-4.500 6.500-4.500S14.500 8 14.500 8s-2.400 4.500-6.500 4.500S1.500 8 1.500 8M2.500 13.500 13.500 2.500",
        "menu" => "M2.500 4h11M2.500 8h11M2.500 12h11",
        "sort" => "M2.500 4h11M2.500 8h7M2.500 12h3.500",
        "copy" => "M5.500 5.500h8v8h-8zM10.500 5.500v-3h-8v8h3",
        "open" => "M9 2.500h4.500V7M13.500 2.500 7.500 8.500M11.500 9.500v3c0 .6-.4 1-1 1h-7c-.6 0-1-.4-1-1v-7c0-.6.4-1 1-1h3",
        "warn" => "M8 2 14.500 13.500h-13zM8 6.500V10M8 11.900v.1",
        _ => return None,
    })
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
        .px(em(6.))
        .child(icon(name, t.text))
}

/// A button without its content.
pub fn frame(
    t: Theme,
    id: impl Into<ElementId>,
    label: SharedString,
    kind: Kind,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    let (bg, border, fg) = match kind {
        Kind::Primary => (t.accent, t.accent, t.on_accent),
        Kind::Danger => (t.surface, t.border, t.failure),
        Kind::Plain => (t.surface, t.border, t.text),
        Kind::Quiet => (gpui::transparent_black(), gpui::transparent_black(), t.text),
    };
    let id = id.into();
    map::spot_if(div().id(id.clone()), id, label.clone(), enabled)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(em(6.))
        .h(em(28.))
        .px(em(12.))
        .rounded(em(6.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .whitespace_nowrap()
        .when(kind == Kind::Primary, |d| d.font_weight(FontWeight::SEMIBOLD))
        .when(!enabled, |d| d.opacity(0.5))
        .when(enabled, |d| {
            d.tab_index(0)
                .cursor_pointer()
                .hover(move |s| {
                    if kind == Kind::Primary { s.opacity(0.9) } else { s.bg(t.press()) }
                })
                .focus_visible(move |s| ring(s, if kind == Kind::Primary { t.text } else { t.accent }))
                .on_click(on_click)
        })
}

/// Where the keyboard is: two pixels at the edge of a control, of which its
/// border is the first. Inside, so that no list cuts it off.
pub fn ring<S: Styled>(s: S, color: Hsla) -> S {
    s.border_color(color).shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), color).spread_radius(px(2.)).inset()])
}

/// A few words beside the pointer.
struct Tip(SharedString);

impl gpui::Render for Tip {
    fn render(&mut self, window: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let t = Theme::of(window.appearance());
        div().pt(em(6.)).pl(em(8.)).child(
            div().max_w(em(320.)).px(em(8.)).py(em(5.)).rounded(em(6.)).border_1().border_color(t.border).bg(t.surface).shadow_md()
                .font_family("Inter").text_size(em(12.)).line_height(em(17.)).text_color(t.text).child(self.0.clone()),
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
        .rounded(em(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .tab_index(0)
        .cursor_pointer()
        .focus_visible(move |s| ring(s, t.accent))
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
                .border_color(if on { t.accent } else { t.text_2 })
                .when(on && !round, |d| d.bg(t.accent).child(icon("check", t.on_accent)))
                .when(on && round, |d| d.child(div().size(em(8.)).rounded(em(4.)).bg(t.accent))),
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
    let own = [t.stored, t.committed, t.recoverable, t.verified, t.backed_up, t.preview][index];
    let color = match mark {
        Mark::Failed => t.failure,
        Mark::Pending => t.pending,
        Mark::Filled if full => own,
        Mark::Filled => t.text_2,
        Mark::Hollow => t.text_2.opacity(0.6),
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
