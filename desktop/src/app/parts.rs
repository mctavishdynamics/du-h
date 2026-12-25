//! Pieces that the surfaces share.

use super::*;

/// The reason of a button that needs the service.
pub(super) const AWAY: &str = "The service is unreachable.";

pub(super) fn row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap(em(8.))
}

/// A bar and a heading, each with the seam below it.
pub(super) const BAR: f32 = 45.;
pub(super) const HEAD: f32 = 29.;

/// A bar over a surface, with its title and its actions.
pub(super) fn bar(t: Theme) -> gpui::Div {
    div().h(em(BAR)).flex_none().flex().items_center().gap(em(8.)).px(em(12.)).bg(t.bar()).shadow(vec![theme::lit()]).border_b_1().border_color(t.seam)
}

/// The heading of a column or of a part of the details.
pub(super) fn head(t: Theme) -> gpui::Div {
    div().h(em(HEAD)).flex_none().flex().items_center().gap(em(8.)).px(em(12.)).bg(t.heading()).shadow(vec![theme::lit()]).border_b_1().border_color(t.seam)
        .text_size(em(12.)).font_weight(FontWeight::SEMIBOLD)
}

/// An etched line at the lower edge: a dark one and a lit one below it.
pub(super) fn etched(d: gpui::Div) -> gpui::Div {
    d.relative().border_b_1().border_color(theme::black(0.24))
        .child(div().absolute().left_0().right_0().bottom(px(-2.)).h(px(1.)).bg(theme::white(0.09)))
}

pub(super) fn line(_: Theme) -> gpui::Div {
    etched(div().flex().items_center().gap(em(12.)).min_h(em(44.)).py(em(8.)))
}

pub(super) fn two(t: Theme, first: String, second: String) -> gpui::Div {
    div().flex_1().min_w(em(0.)).flex().flex_col().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(first)).child(div().text_size(em(12.)).text_color(t.dim).child(second))
}

/// A problem in words: white, beside a lamp in its colour.
pub(super) fn trouble(color: gpui::Hsla, words: impl Into<SharedString>) -> gpui::Div {
    div().flex().gap(em(8.)).child(div().h(em(18.)).flex().items_center().child(ui::lamp(color))).child(div().flex_1().min_w(em(0.)).child(words.into()))
}

/// The same, or quiet words when it is none.
pub(super) fn said(t: Theme, color: Option<gpui::Hsla>, words: impl Into<SharedString>) -> gpui::Div {
    match color { Some(c) => trouble(c, words), None => div().text_color(t.dim).child(words.into()) }
}

/// The look of a banner over the page: a lamp, the words and what one can do.
pub(super) fn banner_look(t: Theme, d: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    d.flex_none().flex().items_center().gap(em(8.)).min_h(em(44.)).px(em(12.)).py(em(8.)).bg(t.heading()).shadow(vec![theme::lit()]).border_b_1().border_color(t.seam)
}

pub(super) fn banner_line(t: Theme, id: &'static str, color: Option<gpui::Hsla>, words: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    let words = words.into();
    map::spot(div().id(id), id, words.clone()).role(if color == Some(t.failure) { Role::Alert } else { Role::Status }).aria_label(words.clone()).map(|d| banner_look(t, d))
        .children(color.map(ui::lamp)).child(div().flex_1().min_w(em(0.)).child(words))
}

/// A heading with room above it, so that sections stand apart.
pub(super) fn section(s: &str) -> gpui::Div {
    div().pt(em(24.)).child(heading(s, 14.))
}

pub(super) fn heading(s: &str, px_size: f32) -> impl IntoElement + use<> {
    let id = SharedString::from(format!("h-{s}"));
    map::spot(div().id(id.clone()), id, s.to_string()).role(Role::Heading).aria_label(s.to_string()).text_size(em(px_size)).font_weight(FontWeight::SEMIBOLD).child(s.to_string())
}

/// Why nothing is here, and what fills it.
pub(super) fn empty(t: Theme, title: &str, words: &str) -> gpui::Div {
    div().flex_1().flex().flex_col().items_center().justify_center().gap(em(8.)).py(em(48.))
        .child(heading(title, 14.))
        .child(div().max_w(em(380.)).text_center().text_color(t.dim).child(words.to_string()))
}

/// The one fact that a surface about safety opens with, beside the mark of
/// its flag.
pub(super) fn standing(t: Theme, flag: usize, mark: Mark, title: String, words: String, actions: Vec<El>) -> El {
    let tone = match mark { Mark::Failed => Some(t.failure), Mark::Pending => Some(t.pending), _ => None };
    plate(t).child(div().h_full().flex_none().child(ui::glyph(t, flag, mark, true, 20.)))
        .child(div().flex_1().min_w(em(240.)).flex().flex_col().gap(em(4.))
            .child(heading_in(&title, 14., tone))
            .child(div().text_color(t.dim).child(words)))
        .children(actions)
        .into_any_element()
}

/// The sunk ground of a fact, where a problem colour may colour words.
fn plate(t: Theme) -> gpui::Div {
    div().p(em(12.)).flex().flex_wrap().items_center().gap(em(12.)).rounded(em(4.)).border_1().border_color(t.edge).bg(t.well).shadow(vec![theme::sunk()])
}

/// A lasting fact that needs the owner and belongs to none of the marks.
pub(super) fn notice(t: Theme, title: &str, words: &str, actions: Vec<El>) -> El {
    plate(t).child(div().h_full().flex_none().child(icon("warn", t.pending)))
        .child(div().flex_1().min_w(em(240.)).flex().flex_col().gap(em(4.))
            .child(heading_in(title, 14., Some(t.pending)))
            .child(div().text_color(t.dim).child(words.to_string())))
        .children(actions)
        .into_any_element()
}

fn heading_in(s: &str, size: f32, color: Option<gpui::Hsla>) -> gpui::Div {
    div().when_some(color, |d, c| d.text_color(c)).child(heading(s, size))
}

pub(super) fn state(t: Theme, s: &str) -> gpui::Div {
    div().flex_1().flex().items_center().justify_center().text_color(t.dim).child(s.to_string())
}

pub(super) fn facts(t: Theme, list: Vec<(&'static str, String)>) -> gpui::Div {
    facts_beside(t, 110., list)
}

/// Facts whose names need this much room.
pub(super) fn facts_beside(t: Theme, names: f32, list: Vec<(&'static str, String)>) -> gpui::Div {
    div().flex().flex_col().gap(em(4.)).children(list.into_iter().map(|(k, v)| {
        div().flex().gap(em(12.)).child(div().w(em(names)).flex_none().text_color(t.dim).child(k)).child(div().flex_1().min_w(em(0.)).child(v))
    }))
}

pub(super) fn nav(t: Theme, id: impl Into<gpui::ElementId>, label: String, on: bool) -> gpui::Stateful<gpui::Div> {
    let id = id.into();
    map::spot(div().id(id.clone()), id, label.clone()).role(Role::Button).aria_label(label).tab_index(0).cursor_pointer()
        .map(|d| line_of(t, d, if on { Lit::On } else { Lit::Off }, false, true))
        .focus_visible(move |s| ui::ring(s, t.text))
}

/// Whether a row is lit: it is selected, or on the way to the open folder.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Lit {
    On,
    Way,
    Off,
}

/// The look of a row of a list: 24 high, sunk with a lit edge when it is
/// selected. `block` joins it to a selected one above it.
pub(super) fn line_of<D: Styled + ParentElement + gpui::InteractiveElement + gpui::prelude::FluentBuilder>(t: Theme, d: D, lit: Lit, block: bool, stripe: bool) -> D {
    d.relative().w_full().flex().flex_none().items_center().gap(em(8.)).h(em(24.)).px(em(11.)).border_1().border_color(gpui::transparent_black()).whitespace_nowrap()
        .map(|d| match lit {
            Lit::On => d.bg(t.chosen()).when(!block, |d| d.shadow(vec![theme::sunk()])).font_weight(FontWeight::SEMIBOLD),
            Lit::Way => d.bg(t.way),
            Lit::Off => d.when(stripe, |d| d.bg(t.stripe)).hover(move |s| s.bg(t.hover)),
        })
        .when(lit != Lit::Off, |d| d.child(edge(lit == Lit::On).left(em(3.)).top(em(4.)).bottom(em(4.))))
}

/// The lit edge of what is selected, and the dimmer one on the way to it.
pub(super) fn edge(on: bool) -> gpui::Div {
    div().absolute().w(em(3.)).rounded(em(1.5)).bg(if on { gpui::white() } else { gpui::rgb(0xb4b4b4).into() })
        .when(on, |d| d.shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), theme::white(0.5)).blur_radius(px(6.))]))
}

/// A row of a list in which the arrow keys move and the list has the focus.
pub(super) fn option(t: Theme, id: impl Into<gpui::ElementId>, label: String, on: bool, focused: bool) -> gpui::Stateful<gpui::Div> {
    let id = id.into();
    map::spot(div().id(id.clone()), id, label.clone()).role(Role::ListBoxOption).aria_label(label).aria_selected(on)
        .map(|d| line_of(t, d, if on { Lit::On } else { Lit::Off }, false, false))
        .when(on, |d| d.aria_active_descendant())
        .when(on && focused, |d| ui::ring(d, t.text))
}
