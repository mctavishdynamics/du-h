//! Pieces that the surfaces share.

use super::*;

/// The reason of a button that needs the service.
pub(super) const AWAY: &str = "The service is unreachable.";

pub(super) fn row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap(em(8.))
}

pub(super) fn columns() -> gpui::Div {
    div().flex().items_center().gap(em(12.)).px(em(16.)).flex_none()
}

pub(super) fn bar(t: Theme) -> gpui::Div {
    div().h(em(44.)).flex_none().flex().items_center().gap(em(8.)).px(em(16.)).bg(t.surface).border_b_1().border_color(t.border)
}

pub(super) fn line(t: Theme) -> gpui::Div {
    div().flex().items_center().gap(em(12.)).min_h(em(40.)).py(em(8.)).border_b_1().border_color(t.border)
}

pub(super) fn two(t: Theme, first: String, second: String) -> gpui::Div {
    div().flex_1().min_w(em(0.)).flex().flex_col().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(first)).child(div().text_size(em(12.)).text_color(t.text_2).child(second))
}

/// A heading with room above it, so that sections stand apart.
pub(super) fn section(s: &str) -> gpui::Div {
    div().pt(em(18.)).child(heading(s, 13.))
}

pub(super) fn heading(s: &str, px_size: f32) -> impl IntoElement + use<> {
    let id = SharedString::from(format!("h-{s}"));
    map::spot(div().id(id.clone()), id, s.to_string()).role(Role::Heading).aria_label(s.to_string()).text_size(em(px_size)).font_weight(FontWeight::SEMIBOLD).child(s.to_string())
}

/// Why nothing is here, and what fills it.
pub(super) fn empty(t: Theme, title: &str, words: &str) -> gpui::Div {
    div().flex_1().flex().flex_col().items_center().justify_center().gap(em(8.)).py(em(48.))
        .child(heading(title, 15.))
        .child(div().max_w(em(380.)).text_center().text_color(t.text_2).child(words.to_string()))
}

/// The one fact that a surface about safety opens with, beside the mark of
/// its flag.
pub(super) fn standing(t: Theme, flag: usize, mark: Mark, title: String, words: String, actions: Vec<El>) -> El {
    let tone = match mark { Mark::Failed => Some(t.failure), Mark::Pending => Some(t.pending), _ => None };
    div().p(em(16.)).flex().flex_wrap().items_center().gap(em(14.)).rounded(em(6.)).border_1()
        .border_color(tone.map_or(t.border, |c| c.opacity(0.4)))
        .bg(tone.map_or(t.surface, |c| c.opacity(0.07)))
        .child(div().h_full().flex_none().child(ui::glyph(t, flag, mark, true, 20.)))
        .child(div().flex_1().min_w(em(240.)).flex().flex_col().gap(em(2.))
            .child(div().when_some(tone, |d, c| d.text_color(c)).child(heading(&title, 15.)))
            .child(div().text_color(t.text_2).child(words)))
        .children(actions)
        .into_any_element()
}

/// A lasting fact that needs the owner and belongs to none of the marks.
pub(super) fn notice(t: Theme, title: &str, words: &str, actions: Vec<El>) -> El {
    div().p(em(16.)).flex().flex_wrap().items_center().gap(em(14.)).rounded(em(6.)).border_1().border_color(t.pending.opacity(0.4)).bg(t.pending.opacity(0.07))
        .child(div().h_full().flex_none().child(icon("warn", t.pending)))
        .child(div().flex_1().min_w(em(240.)).flex().flex_col().gap(em(2.))
            .child(div().text_color(t.pending).child(heading(title, 15.)))
            .child(div().text_color(t.text_2).child(words.to_string())))
        .children(actions)
        .into_any_element()
}

pub(super) fn state(t: Theme, s: &str) -> gpui::Div {
    div().flex_1().flex().items_center().justify_center().text_color(t.text_2).child(s.to_string())
}

pub(super) fn facts(t: Theme, list: Vec<(&'static str, String)>) -> gpui::Div {
    facts_beside(t, 110., list)
}

/// Facts whose names need this much room.
pub(super) fn facts_beside(t: Theme, names: f32, list: Vec<(&'static str, String)>) -> gpui::Div {
    div().flex().flex_col().gap(em(4.)).children(list.into_iter().map(|(k, v)| {
        div().flex().gap(em(12.)).child(div().w(em(names)).flex_none().text_color(t.text_2).child(k)).child(div().flex_1().min_w(em(0.)).child(v))
    }))
}

pub(super) fn nav(t: Theme, id: impl Into<gpui::ElementId>, label: String, on: bool) -> gpui::Stateful<gpui::Div> {
    entry(t, id, label, on).role(Role::Button).tab_index(0).focus_visible(move |s| ui::ring(s, t.accent))
}

/// The look of a line in the sidebar.
pub(super) fn entry(t: Theme, id: impl Into<gpui::ElementId>, label: String, on: bool) -> gpui::Stateful<gpui::Div> {
    let id = id.into();
    map::spot(div().id(id.clone()), id, label.clone()).aria_label(label).flex().flex_none().items_center().gap(em(8.)).h(em(28.)).px(em(8.)).rounded(em(6.)).border_1().border_color(gpui::transparent_black()).cursor_pointer()
        .when(on, |d| d.bg(t.selected()))
        .when(!on, |d| d.hover(move |s| s.bg(t.hover())))
}

/// A row of a list in which the arrow keys move and the list has the focus.
pub(super) fn option(t: Theme, id: impl Into<gpui::ElementId>, label: String, on: bool, focused: bool) -> gpui::Stateful<gpui::Div> {
    let id = id.into();
    map::spot(div().id(id.clone()), id, label.clone()).role(Role::ListBoxOption).aria_label(label).aria_selected(on).flex().items_center().gap(em(8.)).rounded(em(6.)).border_1()
        .border_color(gpui::transparent_black())
        .when(on, |d| d.bg(t.selected()).aria_active_descendant())
        .when(on && focused, |d| ui::ring(d, t.accent))
}
