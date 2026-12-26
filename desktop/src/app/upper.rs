//! The upper half: the preview of the selected file or the tiles of what is
//! open, the details beside it, and the preview over the whole window.

use gpui::{Size, size};

use super::*;
use super::browse::Act;

/// A tile: its least width, the height of its picture and of all of it.
const TILE: f32 = 176.;
const PICTURE: f32 = 104.;
const WHOLE: f32 = PICTURE + 46.;
const GAP: f32 = 8.;
/// The room around a preview, and around tiles.
const ROOM: f32 = 24.;
const EDGE: f32 = 12.;

/// How large a picture shows in this room, and how large when enlarged.
fn fits(own: Size<f32>, room: Size<f32>) -> (Size<f32>, Size<f32>) {
    let part = (room.width / own.width).min(room.height / own.height).min(1.);
    let fit = own.map(|n| (n * part).max(1.));
    let more = 1.6_f32.max(1. / part);
    (fit, fit.map(|n| n * more))
}

impl Drive {
    /// What an action is for: what the menu was opened for, what is
    /// selected, or else the open folder. The vault itself has no action.
    pub(super) fn aim(&self) -> Vec<Value> {
        if let Some(aimed) = &self.aimed {
            return aimed.clone();
        }
        let picked = self.list.picked();
        if !picked.is_empty() {
            return picked;
        }
        self.open_one().into_iter().collect()
    }

    /// The open folder as an item, unless it is the top.
    pub(super) fn open_one(&self) -> Option<Value> {
        if self.view != View::Files || self.list.found.is_some() {
            return None;
        }
        let path = self.list.listing["path"].as_array()?;
        let here = path.last()?;
        let up = path.len().checked_sub(2).map_or(text(&self.vault, "root"), |i| text(&path[i], "id"));
        Some(json!({"id": here["id"], "name": here["name"], "kind": "folder", "parent": up, "path": self.list.folder_path()}))
    }

    /// The one file that is selected.
    pub(super) fn shown_file(&self) -> Option<Value> {
        match &self.list.picked()[..] {
            [e] if !is_folder(e) && text(e, "kind") != "share" => Some(e.clone()),
            _ => None,
        }
    }

    /// The file whose large preview the upper half shows.
    pub(super) fn large(&self) -> Option<Value> {
        if self.from_tiles { None } else { self.shown_file() }
    }

    /// The rows that the tiles show: the selected ones, or all.
    fn tiled(&self) -> Vec<usize> {
        let all = 0..self.list.rows.len();
        if self.from_tiles || self.list.selected.is_empty() || self.slim() {
            return all.collect();
        }
        all.filter(|i| self.list.selected.contains(text(&self.list.rows[*i], "id"))).collect()
    }

    /// How many tiles stand beside each other.
    pub(super) fn across(&self) -> usize {
        let grid = if self.slim() { self.grid } else { self.tiles };
        if !grid {
            return 1;
        }
        let wide = if self.slim() { self.width } else { self.width - self.details_width() - 1. };
        (((wide - 2. * EDGE + GAP) / (TILE + GAP)) as usize).max(1)
    }

    fn files_here(&self) -> Vec<usize> {
        let file = |e: &Value| !is_folder(e) && !is_job(e) && text(e, "kind") != "share";
        (0..self.list.rows.len()).filter(|i| file(&self.list.rows[*i])).collect()
    }

    /// The previous or the next file.
    fn step_file(&mut self, on: bool, cx: &mut Context<Self>) {
        let all = self.files_here();
        let Some(at) = all.iter().position(|i| *i == self.list.cursor) else { return };
        let to = if on { at + 1 } else { at.wrapping_sub(1) };
        if let Some(i) = all.get(to) {
            self.list.select(*i, false, false);
            self.enlarged = false;
            self.follow_cursor();
            cx.notify();
        }
    }

    pub(super) fn show_full(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown_file().is_some() && !self.covered() {
            self.full = true;
            self.enlarged = false;
            window.focus(&self.full_focus.clone(), cx);
            cx.notify();
        }
    }

    pub(super) fn close_full(&mut self, cx: &mut Context<Self>) {
        self.full = false;
        self.enlarged = false;
        self.refocus = true;
        cx.notify();
    }

    // -- the preview or the tiles ------------------------------------------------------

    pub(super) fn upper(&mut self, t: Theme, wide: f32, high: f32, window: &mut Window, cx: &mut Context<Self>) -> El {
        if let Some(e) = self.large() {
            let name = text(&e, "name").to_string();
            let stage = self.stage(t, &e, size(wide, high - parts::BAR), window, cx);
            let buttons = self.stage_buttons(t, &e, true, cx);
            let room = wide - 24. - if self.has_picture(&e) { 390. } else { 300. };
            let title = columns::shorten(&name, room.max(60.), |s| self.wide(s, true, window));
            return div().size_full().flex().flex_col()
                .child(bar(t).child(div().flex_1().min_w(em(0.)).truncate().font_weight(FontWeight::SEMIBOLD).child(title)).children(buttons))
                .child(stage).into_any_element();
        }
        div().size_full().flex().flex_col().child(self.tiles_bar(t, cx)).child(self.tiles_view(t, wide, high - parts::BAR, window, cx)).into_any_element()
    }

    /// The heading over tiles: what they are of, how many, and their form.
    fn tiles_bar(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let (n, all) = (self.list.selected.len(), self.list.rows.len());
        let found = self.list.found.as_ref().filter(|_| self.view == View::Files);
        let title = if n > 0 && !self.from_tiles { "Selection".to_string() } else if found.is_some() { "Results".into() } else if self.view == View::Files { self.folder_name() } else { self.view.title().into() };
        let failed = !self.search_failed.is_empty();
        let known = self.list.ready() || self.list.found.is_some();
        let count = if failed { format!("The search failed: {}", self.search_failed) }
            else if n > 0 { format!("{n} of {}", ui::plural(all, "item")) }
            else if let Some(f) = found { format!("{} on this device", files::matches(all, f["total"].as_u64())) }
            else if known { ui::plural(all, "item") } else { String::new() };
        let coverage = found.map(|f| &f["coverage"]);
        bar(t).child(div().flex_none().max_w(em(260.)).truncate().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().flex_1())
            .when(found.is_some() && self.may_narrow(), |d| d.child(ui::check(t, "only-here", "Only in this folder", self.only_here, cx.listener(|this, _, _, cx| {
                this.only_here = !this.only_here;
                this.run_search(cx);
                cx.notify();
            })).flex_none().text_size(em(12.))))
            .when(failed, |d| d.child(ui::lamp(t.failure)))
            .child(map::spot(div().id("matches"), "matches", count.clone()).role(Role::Status).aria_label(count.clone()).min_w(em(0.)).truncate().text_size(em(12.)).child(count))
            .when(coverage.is_some_and(|c| c["indexed"] != c["total"]) || files::unread(coverage), |d| {
                let words = coverage.filter(|_| files::unread(coverage)).map_or("Some items are not indexed yet".to_string(), |c| files::content_words(&c["content"]));
                d.child(div().id("coverage").flex_none().tooltip(ui::tip(words)).child(ui::lamp(t.pending)))
            })
            .when(failed, |d| d.child(button(t, "search-again", "Try again", Kind::Plain, true, cx.listener(|this, _, _, cx| {
                if this.view == View::Recent { this.load_page(cx) } else { this.run_search(cx) }
                cx.notify()
            }))))
            .child(self.picker(t, cx))
            .into_any_element()
    }

    /// Tiles or a list: two keys in one, of which the chosen one is down.
    fn picker(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let grid = if self.slim() { self.grid } else { self.tiles };
        let half = |tiles: bool, cx: &mut Context<Self>| {
            let on = tiles == grid;
            let (sign, label) = if tiles { ("grid", "Show as tiles") } else { ("list", "Show as a list") };
            let id = if on { "view-now" } else { "view" };
            map::spot(div().id(id), id, label).role(Role::RadioButton).aria_label(label).aria_toggled(if on { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                .w(em(32.)).h_full().flex().items_center().justify_center().tab_index(0).cursor_pointer().tooltip(ui::tip(label))
                .map(|d| if tiles { d.rounded_l(em(3.)) } else { d.rounded_r(em(3.)) })
                .map(|d| if on { d.bg(t.chosen()).shadow(vec![theme::sunk()]) } else { d.bg(t.face()).shadow(theme::raised().into_iter().take(1).collect()).hover(move |s| s.bg(t.face_hover())) })
                .focus_visible(move |s| s.shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), if on { t.text } else { t.ink }).spread_radius(px(2.)).inset()]))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.slim() { this.grid = tiles } else { this.tiles = tiles }
                    cx.notify();
                }))
                .child(icon(sign, if on { t.text } else { t.ink }))
        };
        div().flex_none().h(em(28.)).flex().rounded(em(4.)).border_1().border_color(t.edge).shadow(vec![gpui::BoxShadow::new(px(0.), px(1.), theme::black(0.32)).blur_radius(px(3.))])
            .child(half(true, cx)).child(half(false, cx)).into_any_element()
    }

    /// What stands in the place of the rows and the tiles: that they are
    /// being read, why they could not be, or that there are none.
    pub(super) fn instead(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let words = |s: &str| div().px(em(12.)).py(em(8.)).text_color(t.soft).child(s.to_string()).into_any_element();
        let found = self.list.found.as_ref();
        if !self.list.ready() && found.is_none() {
            return Some(if !self.list.failed.is_empty() { words("Not read yet") } else if self.opened.elapsed() < SKELETON { div().flex_1().into_any_element() } else { columns::skeleton(t).into_any_element() });
        }
        let _ = cx;
        self.list.rows.is_empty().then(|| match self.view {
            _ if found.is_some_and(|f| f["reading"] == true) => div().flex_1().into_any_element(),
            View::Files if found.is_some() => words("Nothing matches"),
            View::Files => words("Empty"),
            View::Trash if self.unread.is_some() => words("Not read yet"),
            _ => words("Nothing is here"),
        })
    }

    /// The same for the upper half, with what helps.
    fn instead_large(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let found = self.list.found.as_ref();
        if !self.list.ready() && found.is_none() {
            return Some(if !self.list.failed.is_empty() {
                let why = if self.online { self.list.failed.as_str() } else {
                    "This computer has not read this folder since it was unlocked. It goes on by itself when the service answers."
                };
                empty(t, "The folder is not here yet", why)
                    .child(button(t, "read-again", "Try again", Kind::Plain, true, cx.listener(|this, _, _, cx| this.load_folder(cx)))).into_any_element()
            } else if self.opened.elapsed() < SKELETON {
                div().flex_1().into_any_element()
            } else {
                div().flex_1().p(em(EDGE)).flex().flex_wrap().gap(em(GAP)).overflow_hidden().children((0..4).map(|_| div().w(em(TILE)).h(em(WHOLE)).rounded(em(4.)).bg(theme::black(0.08)))).into_any_element()
            });
        }
        if !self.list.rows.is_empty() {
            return None;
        }
        Some(match self.view {
            _ if found.is_some_and(|f| f["reading"] == true) => div().flex_1(),
            View::Recent => empty(t, "No files yet", "The newest files of the vault show here, from every device."),
            View::Trash => match &self.unread {
                Some(why) => empty(t, "The trash", why),
                None => empty(t, "The trash is empty", "What you move to the trash stays here for 30 days and can be put back."),
            },
            View::Shared => empty(t, "No shared folders", "A shared folder is a vault of its own that several people use.").child(self.share_keys(t, cx)),
            View::Files if found.is_some() => empty(t, "Nothing matches", "The search looks at names, at the text of documents and at the tags of pictures, songs and videos, in the whole vault."),
            _ => empty(t, "This folder is empty", "Drop files here, or use Upload. They are encrypted on this computer before they are sent."),
        }.into_any_element())
    }

    fn tiles_view(&mut self, t: Theme, wide: f32, high: f32, window: &mut Window, cx: &mut Context<Self>) -> El {
        let grid = if self.slim() { self.grid } else { self.tiles };
        let strip = self.uploading_strip(t);
        let body: El = if let Some(e) = self.instead_large(t, cx) { e } else {
            let shown = self.tiled();
            let focused = self.tile_focus.is_focused(window) || self.slim() && self.list_focus.is_focused(window);
            let across = self.across();
            let n = shown.len().div_ceil(across);
            let each = ((wide - 2. * EDGE + GAP) / across as f32 - GAP).floor();
            let whole = self.whole();
            uniform_list(if grid { "tiles" } else { "tile-rows" }, n, cx.processor(move |this, range: Range<usize>, window, cx| {
                range.map(|r| {
                    let of = &shown[(r * across).min(shown.len())..((r + 1) * across).min(shown.len())];
                    if let (Some(a), Some(b)) = (of.first(), of.last()) {
                        this.want(*a..*b + 1, cx);
                    }
                    if grid {
                        div().h(em(whole + GAP)).px(em(EDGE)).flex().gap(em(GAP)).children(of.iter().map(|i| this.tile(t, *i, each, focused, window, cx))).into_any_element()
                    } else {
                        div().children(of.iter().map(|i| this.tile_row(t, *i, wide, focused, window, cx))).into_any_element()
                    }
                }).collect::<Vec<_>>()
            })).track_scroll(&self.tile_scroll).flex_1().when(grid, |d| d.pt(em(EDGE - 1.)).pb(em(EDGE - GAP))).into_any_element()
        };
        let _ = high;
        let base = div().id("stage").role(Role::ListBox).aria_label("What is open, as tiles").relative().flex_1().min_h(em(0.)).flex().flex_col().bg(t.stage)
            .on_key_down(cx.listener(Self::list_key))
            .on_hover(cx.listener(|this, on: &bool, _, cx| this.points(1, *on, cx)))
            .when(self.can_add(), |d| d.drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(t.hover)))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, _, cx| this.dropped(dropped.0.to_vec(), cx)))
            // A press beside the tiles ends the selection.
            .on_click(cx.listener(|this, _, _, cx| {
                this.list.selected.clear();
                this.from_tiles = false;
                cx.notify();
            }))
            .children(strip)
            .child(div().flex_1().min_h(em(0.)).flex().flex_col().when(self.searching, |d| d.opacity(0.6)).child(body))
            .child(shade());
        if self.slim() { base.track_focus(&self.list_focus) } else { base.track_focus(&self.tile_focus) }.into_any_element()
    }

    /// What a row and a tile share: the role, the selection and the mouse.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn item(&self, t: Theme, id: gpui::ElementId, i: usize, row: bool, focused: bool, spoken: String, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let e = &self.list.rows[i];
        let on = self.list.selected.contains(text(e, "id"));
        let entry = e.clone();
        let base = map::spot(div().id(id.clone()), id, spoken.clone());
        let naming = self.names(Some(text(e, "id")));
        let real = !matches!(self.view, View::Trash | View::Shared) && !naming;
        let base = if real { self.carries(base, e) } else { base };
        let base = if is_folder(e) && real { let base = self.takes(base, text(e, "id"), t, cx); self.opens_under(base, text(e, "id").into(), cx) } else { base };
        base
            .role(Role::ListBoxOption)
            .aria_label(spoken)
            .aria_selected(on)
            .aria_position_in_set(i + 1)
            .aria_size_of_set(self.list.rows.len())
            .when(self.list.cursor == i && focused, |d| d.aria_active_descendant())
            .when(e["saving"] == true, |d| d.opacity(0.65))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |this, m: &gpui::MouseDownEvent, w, cx| {
                if this.list.rows.get(i).is_some_and(|e| !this.list.selected.contains(text(e, "id"))) {
                    this.list.select(i, false, false);
                    this.from_tiles = !row;
                }
                this.list.cursor = i;
                // The list would take the focus back from the menu.
                w.prevent_default();
                cx.stop_propagation();
                this.open_actions(m.position, w, cx);
            }))
            .on_click(cx.listener(move |this, c: &gpui::ClickEvent, w, cx| {
                cx.stop_propagation();
                let m = c.modifiers();
                let id = text(&entry, "id").to_string();
                let again = c.click_count() > 1;
                // The second press may land on what the first one brought here.
                if again && !this.clicked.is_empty() && this.clicked != id {
                    return;
                }
                this.clicked = id;
                let adds = m.shift || m.control || m.platform || this.selecting;
                w.focus(&if row || !adds { this.list_focus.clone() } else { this.tile_focus.clone() }, cx);
                if adds {
                    if !row && this.list.selected.is_empty() || this.selecting {
                        this.from_tiles = !row || this.selecting;
                    }
                    this.list.select(i, m.shift, !m.shift);
                    return cx.notify();
                }
                let opens = (is_folder(&entry) || text(&entry, "kind") == "share") && this.view != View::Trash;
                if opens && !again {
                    this.open(&entry, w, cx);
                } else if again {
                    if !opens { this.open(&entry, w, cx) }
                } else {
                    this.list.select(i, false, false);
                    this.from_tiles = false;
                    this.enlarged = false;
                }
                cx.notify();
            }))
    }

    /// The height of a tile. What was found has a line for its folder, too.
    fn whole(&self) -> f32 {
        if self.placed() { WHOLE + 16. } else { WHOLE }
    }

    fn placed(&self) -> bool {
        self.list.found.is_some() && matches!(self.view, View::Files | View::Recent)
    }

    fn tile(&self, t: Theme, i: usize, wide: f32, focused: bool, window: &Window, cx: &mut Context<Self>) -> El {
        let Some(e) = self.list.rows.get(i) else { return div().into_any_element() };
        let (folder, coming, share, trash) = (is_folder(e), is_job(e), text(e, "kind") == "share", self.view == View::Trash);
        // All that show are selected when the choice was made in the columns.
        let on = (self.from_tiles || self.slim()) && self.list.selected.contains(text(e, "id"));
        let flags = if folder || coming || share || trash { Vec::new() } else { self.evidence(e) };
        let whole = text(e, "name").to_string();
        let name = columns::shorten(&whole, wide - 26., |s| self.wide(s, on, window));
        let cut = name != whole;
        let mark = move || vec![gpui::BoxShadow::new(px(0.), px(0.), t.text).spread_radius(px(1.))];
        let sign = if share { "people" } else if coming { "upload" } else { ui::kind_icon(e) };
        let dim = |words: String| div().min_w(em(0.)).truncate().text_size(em(12.)).font_weight(FontWeight::NORMAL).text_color(t.soft).child(words);
        self.item(t, ("tile", i).into(), i, false, focused, self.spoken(e, &flags), cx)
            .relative().w(em(wide)).h(em(self.whole())).flex_none().flex().flex_col().rounded(em(4.)).border_1().border_color(t.edge).overflow_hidden().cursor_pointer()
            .shadow(vec![gpui::BoxShadow::new(px(0.), px(1.), theme::black(0.18)).blur_radius(px(2.))])
            // The mark of a target lies around the picture, not below it.
            .drag_over::<std::rc::Rc<super::drag::Dragged>>(move |s, _, _, _| if folder { s.shadow(mark()) } else { s })
            .drag_over::<ExternalPaths>(move |s, _, _, _| if folder { s.shadow(mark()) } else { s })
            .map(|d| if on { d.bg(t.chosen()).font_weight(FontWeight::SEMIBOLD) } else { d.bg(t.heading()).hover(move |s| s.bg(t.hover)) })
            .child(div().h(em(PICTURE)).flex_none().flex().items_center().justify_center().overflow_hidden().border_b_1().border_color(t.edge).bg(if on { gpui::rgb(0x3f3f3f).into() } else { t.way })
                .child(match self.picture_of(e, "thumbnail") {
                    Some(p) if !trash => thumbnail(t, e, p, wide - 2., PICTURE - 1.),
                    _ => gpui::svg().path(sign).size(em(32.)).text_color(if folder { t.mark.opacity(0.9) } else { t.mark }).into_any_element(),
                }))
            .child(div().flex_1().min_h(em(0.)).px(em(12.)).flex().flex_col().justify_center()
                .child(div().id(("tile-name", i)).truncate().when(cut, |d| d.tooltip(ui::tip(whole))).child(name))
                .when(self.placed(), |d| d.child(dim(self.tile_place(e)).h(em(16.)).line_height(em(16.))))
                .child(div().h(em(16.)).line_height(em(16.)).flex().items_center().gap(em(8.)).map(|d| {
                    if coming { return d.child(dim(files::stopped_words(&e["job"]))) }
                    if share { return d.child(dim(text(e, "note").into())) }
                    if trash { return d.child(dim(self.place_words(e).unwrap_or_default())) }
                    if folder { return d.child(dim("Folder".into())) }
                    d.child(ui::strip(t, &flags, false)).when(files::conflicts(e), |d| d.child(files::badge(t, ("conflict", i), "conflict", Some(files::CONFLICT)))).children(self.moving(t, i, e))
                })))
            .when(on, |d| d.child(edge(true).left(em(3.)).bottom(em(8.)).h(em(self.whole() - WHOLE + 28.))))
            .when(focused && self.list.cursor == i && window.last_input_was_keyboard(), |d| d.child(div().absolute().inset_0().rounded(em(3.)).border_2().border_color(t.text)))
            .into_any_element()
    }

    /// The folder of a found item and its time, short enough for a tile.
    fn tile_place(&self, e: &Value) -> String {
        let folder = self.folder_of(e).rsplit('/').next().unwrap_or("").to_string();
        let at = e["at"].as_i64().or_else(|| self.list.facts.get(&key(e)).and_then(|f| f["mtimeMs"].as_i64()).map(|ms| ms / 1000));
        at.map_or(folder.clone(), |at| format!("{folder}, {}", ui::ago(at)))
    }

    /// The same as a row of a list, in the upper half.
    fn tile_row(&self, t: Theme, i: usize, wide: f32, focused: bool, window: &Window, cx: &mut Context<Self>) -> El {
        let Some(e) = self.list.rows.get(i) else { return div().h(em(24.)).into_any_element() };
        let (folder, coming, share, trash) = (is_folder(e), is_job(e), text(e, "kind") == "share", self.view == View::Trash);
        // All that show are selected when the choice was made in the columns.
        let on = (self.from_tiles || self.slim()) && self.list.selected.contains(text(e, "id"));
        let flags = if folder || coming || share || trash { Vec::new() } else { self.evidence(e) };
        let f = self.list.facts.get(&key(e));
        let bytes = if trash { e["size"].as_u64() } else { f.and_then(|f| f["size"].as_u64()) }.map(ui::size).unwrap_or_default();
        let name = columns::shorten(text(e, "name"), (wide - 300.).max(60.), |s| self.wide(s, on, window));
        let more = if coming { Some(files::stopped_words(&e["job"])) } else if share { Some(text(e, "note").to_string()) } else { self.place_words(e) };
        self.item(t, ("tile", i).into(), i, false, focused, self.spoken(e, &flags), cx)
            .map(|d| line_of(t, d, if on { Lit::On } else { Lit::Off }, false, false))
            .when(focused && self.list.cursor == i && window.last_input_was_keyboard(), |d| ui::ring(d, t.text))
            .child(icon(if share { "people" } else if coming { "upload" } else { ui::kind_icon(e) }, if on { t.text } else { t.mark }))
            .child(div().flex_1().min_w(em(0.)).truncate().child(name))
            .children(self.moving(t, i, e))
            .when(files::conflicts(e), |d| d.child(files::badge(t, ("conflict", i), "conflict", Some(files::CONFLICT))))
            .when_some(more, |d, m| d.child(div().min_w(em(0.)).truncate().text_size(em(12.)).font_weight(FontWeight::NORMAL).text_color(t.soft).child(m)))
            .when(!flags.is_empty(), |d| d.child(ui::strip(t, &flags, false)))
            .child(div().w(em(68.)).flex_none().flex().justify_end().text_size(em(12.)).font_weight(FontWeight::NORMAL).text_color(t.soft).child(if folder && !trash { "Folder".into() } else { bytes }))
            .into_any_element()
    }

    // -- one file, large --------------------------------------------------------------

    fn role(e: &Value) -> &'static str {
        if e["media"] == "video-poster" { "poster" } else { "preview" }
    }

    fn has_picture(&self, e: &Value) -> bool {
        self.view != View::Trash && self.picture_of(e, Self::role(e)).is_some()
    }

    /// The preview in the middle of its room, or why there is none.
    fn stage(&mut self, t: Theme, e: &Value, room: Size<f32>, window: &mut Window, cx: &mut Context<Self>) -> El {
        let trash = self.view == View::Trash;
        let role = Self::role(e);
        let video = role == "poster" && !trash;
        if !e["media"].is_null() && !trash {
            self.want_picture(e, role, cx);
            if self.full {
                // The neighbours come ahead.
                let all = self.files_here();
                let at = all.iter().position(|i| *i == self.list.cursor).unwrap_or(0);
                for i in [at.checked_sub(1), Some(at + 1)].into_iter().flatten().filter_map(|i| all.get(i)) {
                    let next = self.list.rows[*i].clone();
                    if !next["media"].is_null() {
                        self.want_picture(&next, Self::role(&next), cx);
                    }
                }
            }
        }
        let picture = if trash { None } else { self.picture_of(e, role).or_else(|| self.picture_of(e, "thumbnail")) };
        let plays = video && self.plays(e);
        let track = if video && !plays { self.track(t, e, cx) } else { None };
        let moment = if video && !plays { self.moment(e) } else { None };
        let left = if plays { play::CONTROLS } else if track.is_some() { 34. } else { 0. };
        let inner = size(room.width - 2. * ROOM, room.height - 2. * ROOM - left);
        let open = e.clone();
        let screen = if plays { self.screen(e, inner, cx) } else { None };
        let bar = if plays { self.controls(t, e, cx) } else { None };
        let body: El = match (screen.or(moment), picture) {
            (Some(m), _) => m,
            (_, Some(p)) => {
                let own = p.clone().get_render_image(window, cx).map(|r| r.size(0).map(|n| i32::from(n) as f32 / self.scale / window.scale_factor()));
                let shows = own.map(|own| { let (fit, more) = fits(own, inner); if self.enlarged { more } else { fit } });
                let base = map::spot(div().id("preview"), "preview", format!("Preview of {}", text(e, "name"))).role(Role::Image).aria_label(format!("Preview of {}", text(e, "name"))).flex_none().cursor_pointer()
                    .on_click(cx.listener(move |this, c: &gpui::ClickEvent, w, cx| {
                        cx.stop_propagation();
                        if c.click_count() > 1 {
                            if this.clicked == text(&open, "id") && !this.full { this.open(&open, w, cx) }
                        } else if !this.full {
                            this.clicked.clear();
                            this.show_full(w, cx);
                        }
                    }));
                match shows {
                    Some(s) => base.w(em(s.width)).h(em(s.height)).bg(t.way).shadow(vec![gpui::BoxShadow::new(px(0.), px(2.), theme::black(0.35)).blur_radius(px(10.))]).child(img(p).size_full().object_fit(gpui::ObjectFit::Contain)),
                    None => base.child(img(p).max_w(em(inner.width)).max_h(em(inner.height.max(1.)))),
                }.into_any_element()
            }
            _ => {
                let why = if trash { "It is in the trash. Put it back to see it again.".to_string() } else { self.no_picture(e, role) };
                let makes = !trash && !e["media"].is_null() && !self.unpictured.contains_key(&pictures::name(&key(e), role)) && self.can_write();
                let of = self.list.path_of(e);
                div().max_w(em(380.)).flex().flex_col().items_center().gap(em(12.))
                    .child(gpui::svg().path(ui::kind_icon(e)).size(em(48.)).text_color(t.mark))
                    .child(map::spot(div().id("no-picture"), "no-picture", why.clone()).role(Role::Label).aria_label(why.clone()).w_full().text_center().text_color(t.soft).child(why))
                    .when(makes, |d| d.child(ui::unless(button(t, "make-previews", if self.runs("make-previews") { "Asking…" } else { "Make it now" }, Kind::Plain, self.online && !self.runs("make-previews"), cx.listener(move |this, _, _, cx| this.make_previews(of.clone(), cx))), self.online, AWAY)))
                    .into_any_element()
            }
        };
        let enlarged = self.enlarged;
        div().relative().flex_1().min_h(em(0.)).flex().flex_col().bg(t.stage)
            .child(div().id("stage-room").flex_1().min_h(em(0.)).when(enlarged, |d| d.overflow_scroll())
                .child(div().min_w_full().min_h_full().map(|d| if enlarged { d.w_auto() } else { d.size_full() }).p(em(ROOM)).flex().items_center().justify_center().child(body)))
            .when_some(track, |d, track| d.child(div().flex_none().px(em(ROOM)).pb(em(16.)).child(track)))
            .children(bar)
            .child(shade())
            .into_any_element()
    }

    /// Enlarge, the previous and the next file, and Full screen or Close.
    fn stage_buttons(&self, t: Theme, e: &Value, steps: bool, cx: &mut Context<Self>) -> Vec<El> {
        let all = self.files_here();
        let at = all.iter().position(|i| text(&self.list.rows[*i], "id") == text(e, "id"));
        let mut out = Vec::new();
        if self.has_picture(e) && !self.plays(e) {
            out.push(button(t, "enlarge", if self.enlarged { "Fit" } else { "Enlarge" }, Kind::Plain, true, cx.listener(|this, _, _, cx| {
                this.enlarged = !this.enlarged;
                cx.notify();
            })).w(em(76.)).px(em(0.)).into_any_element());
        }
        if let Some(at) = at.filter(|_| steps) {
            let words = format!("{} of {}", at + 1, all.len());
            out.push(div().flex_none().text_size(em(12.)).child(words).into_any_element());
            let half = |id: &'static str, sign: &'static str, label: &'static str, on: bool, may: bool, cx: &mut Context<Self>| {
                ui::square(t, id, sign, label, may, cx.listener(move |this, _, _, cx| this.step_file(on, cx))).when(!may, |d| d.opacity(1.).text_color(t.ink))
                    .map(|d| if on { d.rounded_l(em(0.)).border_l_0().w(em(27.)) } else { d.rounded_r(em(0.)) })
            };
            out.push(div().flex_none().flex().child(half("step-back", "left", "The file before", false, at > 0, cx)).child(half("step-on", "right", "The next file", true, at + 1 < all.len(), cx)).into_any_element());
        }
        out.push(if self.full {
            button(t, "viewer-close", "Close", Kind::Plain, true, cx.listener(|this, _, _, cx| this.close_full(cx))).w(em(96.)).px(em(0.))
        } else {
            button(t, "full-screen", "Full screen", Kind::Plain, true, cx.listener(|this, _, w, cx| this.show_full(w, cx))).w(em(96.)).px(em(0.))
        }.into_any_element());
        out
    }

    /// The preview over the whole window.
    pub(super) fn viewer(&mut self, t: Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<El> {
        if !self.full {
            return None;
        }
        let Some(e) = self.shown_file() else {
            self.full = false;
            self.refocus = true;
            return None;
        };
        let narrow = self.slim();
        let (wide, high) = (self.width, self.height);
        let stage = self.stage(t, &e, size(wide, high - parts::BAR), window, cx);
        let buttons = self.stage_buttons(t, &e, true, cx);
        let title = columns::shorten(text(&e, "name"), wide - if narrow { 380. } else { 480. }, |s| self.wide(s, true, window));
        Some(div().id("viewer").role(Role::Dialog).aria_label(format!("Preview of {}", text(&e, "name"))).occlude().absolute().inset_0().flex().flex_col().bg(t.stage)
            .track_focus(&self.full_focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                // On a button the keys are the button's.
                let own = this.full_focus.is_focused(window);
                if own && this.video_key(&e.keystroke.key, cx) {
                    return cx.stop_propagation();
                }
                match e.keystroke.key.as_str() {
                    "left" => this.step_file(false, cx),
                    "right" => this.step_file(true, cx),
                    "space" if own => this.close_full(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(bar(t).child(div().flex_1().min_w(em(0.)).truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                .when(self.view != View::Trash, |d| d.child(ui::unless(if narrow {
                    ui::square(t, "viewer-download", "download", "Download", self.online, cx.listener(|this, _, _, cx| this.download(cx)))
                } else {
                    ui::frame(t, "viewer-download", "Download".into(), Kind::Plain, self.online, cx.listener(|this, _, _, cx| this.download(cx))).child(icon("download", t.ink)).child("Download")
                }, self.online, AWAY)))
                .children(buttons))
            .child(stage)
            .into_any_element())
    }

    // -- the details -------------------------------------------------------------------

    pub(super) fn details(&mut self, t: Theme, high: f32, cx: &mut Context<Self>) -> El {
        let picked = self.list.picked();
        let aim = self.aim();
        let kind = match &aim[..] {
            [] if self.list.found.is_some() && self.view == View::Files => "Search",
            [] => "Details",
            [e] if text(e, "kind") == "share" => "Shared folder",
            [e] if is_folder(e) => "Folder",
            [_] => "File",
            _ => "Selection",
        };
        let mut top: Vec<El> = Vec::new();
        let title = |sign: Option<&'static str>, words: String| div().px(em(12.)).pt(em(11.)).pb(em(12.)).flex().gap(em(8.)).text_size(em(14.)).line_height(em(19.)).font_weight(FontWeight::SEMIBOLD)
            .when_some(sign, |d, s| d.child(gpui::svg().path(s).size(em(20.)).mt(em(-1.)).flex_none().text_color(t.text)))
            // The whole name, on as many lines as it needs, up to eight.
            .child(map::spot(div().id("panel-name"), "panel-name", words.clone()).role(Role::Heading).aria_label(words.clone()).flex_1().min_w(em(0.)).line_clamp(8).child(words)).into_any_element();
        match &aim[..] {
            [] => {
                let all = self.list.rows.len();
                let words = if self.list.found.is_some() && self.view == View::Files {
                    if self.searching { "Searching…".into() } else { format!("{} found", ui::plural(all, "item")) }
                } else if self.view == View::Files { self.title() } else { self.view.title().to_string() };
                top.push(title(None, words));
                if self.view == View::Files && self.list.found.is_none() && self.list.ready() {
                    top.push(section_head(t, "Properties", None));
                    top.push(self.contains(t));
                }
                if self.placed() && all > 0 {
                    let size: u64 = self.list.rows.iter().filter_map(|e| self.list.facts.get(&key(e)).and_then(|f| f["size"].as_u64())).sum();
                    top.push(section_head(t, "Properties", None));
                    top.push(properties(t, vec![("Items", all.to_string()), ("Total size", if size > 0 { ui::size(size) } else { String::new() })]));
                }
                if self.view == View::Trash && !self.trash.is_empty() {
                    top.push(section_head(t, "Properties", None));
                    top.push(properties(t, vec![("Items", all.to_string()), ("Total size", ui::size(self.trash_size))]));
                }
            }
            [e] => {
                top.push(title(Some(if text(e, "kind") == "share" { "people" } else { ui::kind_icon(e) }), text(e, "name").into()));
                self.one(t, e, picked.is_empty(), &mut top, cx);
            }
            many => {
                top.push(title(None, format!("{} items selected", many.len())));
                let size: u64 = many.iter().filter_map(|e| if self.view == View::Trash { e["size"].as_u64() } else { self.list.facts.get(&key(e)).and_then(|f| f["size"].as_u64()) }).sum();
                let folders = many.iter().filter(|e| is_folder(e)).count();
                top.push(section_head(t, "Properties", None));
                top.push(properties(t, vec![("Folders", if folders > 0 { folders.to_string() } else { String::new() }), (if folders > 0 && self.view != View::Trash { "Size of files" } else { "Total size" }, ui::size(size))]));
            }
        }
        let mut keys = self.actions(t, &aim, cx);
        // The key for all the rest fills a gap between the others, or stands
        // in the heading. In a low window it is always there, so that the
        // properties keep some room.
        let mut more = None;
        if !aim.is_empty() && !matches!(self.view, View::Trash | View::Shared) {
            let key = button(t, "actions", "More…", Kind::Plain, true, cx.listener(|this, c: &gpui::ClickEvent, w, cx| this.open_actions(c.position(), w, cx))).aria_label("Everything that can be done with it");
            let gap = keys.iter().filter(|k| !k.0).count() % 2 == 1;
            if gap && high >= 360. {
                keys.push((false, key.w_full().px(em(4.)).into_any_element()));
            } else {
                if gap {
                    keys[0].0 = false;
                }
                more = Some(key.h(em(20.)).px(em(8.)).text_size(em(12.)).into_any_element());
            }
        }
        let acts = (!keys.is_empty()).then(|| div().flex_none().child(section_head(t, "Actions", more)).child(div().p(em(12.)).pt(em(11.)).flex().flex_col().gap(em(8.)).children(pairs(keys))));
        // In a very low window everything scrolls together.
        let still = self.height >= 561. && high >= 240.;
        let (below, inside) = if still { (acts, None) } else { (None, acts) };
        div().size_full().flex().flex_col()
            .child(bar(t).child(div().font_weight(FontWeight::SEMIBOLD).child(kind)))
            .child(div().id("side").overflow_y_scroll().min_h(em(0.)).flex_shrink(1.).flex().flex_col().children(top).children(inside))
            .children(below)
            .into_any_element()
    }

    fn contains(&self, t: Theme) -> El {
        let folders = self.list.rows.iter().filter(|e| is_folder(e)).count();
        let files = self.list.rows.iter().filter(|e| !is_folder(e) && !is_job(e)).count();
        properties(t, vec![("Folders", folders.to_string()), ("Files", files.to_string())])
    }

    /// The properties of one item, its evidence and how it plays.
    fn one(&mut self, t: Theme, e: &Value, open: bool, top: &mut Vec<El>, cx: &mut Context<Self>) {
        let trash = self.view == View::Trash;
        if text(e, "kind") == "share" {
            top.push(section_head(t, "Properties", None));
            return top.push(properties(t, vec![("State", text(e, "note").into())]));
        }
        if trash {
            let left = e["daysLeft"].as_u64().unwrap_or(0);
            let held = self.access.iter().any(|a| a["lastCheck"]["passed"] == true && a["lastCheck"]["covered"].as_u64().unwrap_or(0) + 1 >= e["trashed"].as_u64().unwrap_or(u64::MAX));
            top.push(section_head(t, "Properties", None));
            let from = text(e, "from");
            return top.push(properties(t, vec![
                ("Kind", ui::kind_word(e).into()),
                ("Size", ui::size(e["size"].as_u64().unwrap_or(0))),
                ("Was in", if from == "/" { self.title() } else { from.trim_start_matches('/').into() }),
                ("Deleted", ui::when(e["at"].as_i64().unwrap_or(0))),
                ("Goes in", if left > 0 { ui::plural(left as usize, "day") } else { "the next cleanup, past its 30 days".into() }),
                ("Own copy", if held { "A checked copy still holds it".into() } else { String::new() }),
            ]));
        }
        if is_folder(e) {
            top.push(section_head(t, "Properties", None));
            if open {
                return top.push(self.contains(t));
            }
            let parent = self.list.path_of(e);
            let parent = parent.strip_suffix(text(e, "name")).unwrap_or("/").trim_matches('/').to_string();
            return top.push(properties(t, vec![("Kind", "Folder".into()), ("Folder", if parent.is_empty() { self.title() } else { parent })]));
        }
        self.want_facts(vec![e.clone()], cx);
        let flags = self.evidence(e);
        let f = self.list.facts.get(&key(e)).cloned().unwrap_or(Value::Null);
        top.push(div().px(em(12.)).pb(em(12.)).child(ui::strip(t, &flags, true)).into_any_element());
        let path = self.list.path_of(e);
        if let Some(j) = transfers::latest(&self.jobs, text(e, "version"), &path) {
            let words = transfers::state_words(j);
            top.push(map::spot(div().id("side-transfer"), "side-transfer", words.clone()).role(Role::Label).aria_label(words.clone()).px(em(12.)).pb(em(12.)).child(said(t, transfers::is_stuck(j).then_some(t.pending), words)).into_any_element());
        }
        if files::conflicts(e) {
            top.push(div().px(em(12.)).pb(em(12.)).child(trouble(t.pending, files::CONFLICT)).into_any_element());
        }
        self.other_shows(e);
        if e["media"] == "video-poster" {
            let on = self.online;
            let now = self.player.now.as_ref().filter(|_| self.plays(e)).map(|n| n.form);
            let play = |id: &'static str, words: &'static str, form: play::Form, cx: &mut Context<Self>| {
                let path = path.clone();
                let may = on && now.is_none_or(|n| n != form);
                // Another form goes on where this one is.
                ui::unless(button(t, id, words, Kind::Plain, may, cx.listener(move |this, _, _, cx| {
                    let at = this.place_of(&path);
                    this.play_from(&path, form, at, cx);
                })), on, AWAY).w_full().px(em(4.)).into_any_element()
            };
            let (elsewhere, form) = (path.clone(), now.unwrap_or(play::Form::Copy));
            let able = self.converter_for(e, cx);
            let lent = matches!(now, Some(play::Form::Server(_)));
            // Another program cannot jump in what the server sends.
            let form = if lent { play::Form::Copy } else { form };
            let lend = path.clone();
            let server = if able && !lent {
                Some(ui::unless(button(t, "lend", "Let the server convert it…", Kind::Plain, on, cx.listener(move |this, _, _, cx| this.ask_lend(&lend, cx))), on, AWAY))
            } else { None };
            top.push(section_head(t, "Play", None));
            if lent {
                let words = "The server converts this video for you and can read it meanwhile.";
                top.push(map::spot(div().id("lent"), "lent", words).role(Role::Status).aria_label(words).px(em(12.)).pt(em(11.)).child(words).into_any_element());
            }
            let mut plays = vec![
                (false, play("play", "Play", play::Form::Copy, cx)), (false, play("play-original", "Play original", play::Form::Original, cx)), (true, play("play-low", "Play for a slow connection", play::Form::Low, cx)),
                (true, ui::unless(button(t, "play-outside", "Play in another program", Kind::Plain, on, cx.listener(move |this, _, _, cx| {
                    let at = this.place_of(&elsewhere);
                    this.play_outside(&elsewhere, form, at as u64, cx);
                })), on, AWAY).w_full().into_any_element()),
            ];
            if let Some(b) = server {
                plays.insert(2, (true, b.w_full().into_any_element()));
            }
            let plays = pairs(plays);
            top.push(div().p(em(12.)).pt(em(11.)).flex().flex_col().gap(em(8.)).children(plays).into_any_element());
        }
        let folder = path.strip_suffix(text(e, "name")).unwrap_or("/").trim_matches('/').to_string();
        top.push(section_head(t, "Properties", None));
        top.push(properties(t, vec![
            ("Kind", ui::kind_word(e).into()),
            ("Size", f["size"].as_u64().map(ui::size).unwrap_or_default()),
            ("Modified", f["mtimeMs"].as_i64().map(|m| ui::when(m / 1000)).unwrap_or_default()),
            ("Added", match (e["at"].as_i64(), e["device"].as_str()) { (Some(at), Some(d)) => format!("{} from {d}", ui::ago(at)), (Some(at), None) => ui::ago(at), _ => String::new() }),
            ("Folder", if folder.is_empty() { self.title() } else { folder }),
            ("Versions", e["versions"].as_u64().map(|n| n.to_string()).unwrap_or_default()),
            ("Revision", e["revision"].as_u64().map(|n| n.to_string()).unwrap_or_default()),
        ]));
        let (read, reading) = (e.clone(), self.runs(&format!("verify-{}", text(e, "id"))));
        let verify = ui::unless(button(t, "verify", if reading { "Reading it back…" } else { "Verify now" }, Kind::Plain, self.online && !reading, cx.listener(move |this, _, _, cx| this.verify(&read, cx))), self.online, AWAY)
            .h(em(20.)).px(em(8.)).text_size(em(12.)).into_any_element();
        top.push(section_head(t, "Evidence", Some(verify)));
        top.push(div().px(em(12.)).py(em(8.)).flex().flex_col().gap(em(8.)).children(flags.iter().enumerate().map(|(i, f)| {
            div().flex().gap(em(8.))
                .child(div().h(em(18.)).flex().items_center().child(ui::glyph(t, i, f.mark, true, 13.)))
                .child(div().flex_1().min_w(em(0.)).flex().flex_col()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(if f.mark == Mark::Filled { f.name.to_string() } else { format!("{}: {}", f.name, f.mark.word()) }))
                    .child(div().text_size(em(12.)).text_color(t.dim).child(f.text.clone())))
        })).into_any_element());
    }

    /// The keys of the details. True before one that takes the whole width.
    fn actions(&self, t: Theme, aim: &[Value], cx: &mut Context<Self>) -> Vec<(bool, El)> {
        let mut out: Vec<(bool, El)> = Vec::new();
        let online = self.online;
        if self.view == View::Trash {
            let one = |id: &'static str| -> gpui::ElementId { (id, self.list.cursor).into() };
            if let [e] = aim {
                let (id, name) = (text(e, "id").to_string(), text(e, "name").to_string());
                if self.can_write() {
                    let busy = self.runs(&format!("restore-{id}"));
                    out.push((false, button(t, one("restore"), "Put back", Kind::Primary, !busy, cx.listener(move |this, _, _, cx| this.restore(vec![id.clone()], name.clone(), json!({}), cx))).w_full().px(em(4.)).into_any_element()));
                }
                if self.owner() {
                    out.push((false, ui::unless(button(t, one("purge"), "Delete forever", Kind::Danger, online, cx.listener(|this, _, _, cx| this.purge_many(false, cx))), online, AWAY).w_full().px(em(4.)).into_any_element()));
                }
            } else if aim.len() > 1 {
                if self.can_write() {
                    out.push((false, button(t, "restore-marked", "Put back", Kind::Primary, !self.runs("restore-marked"), cx.listener(|this, _, _, cx| this.restore_marked(cx))).w_full().px(em(4.)).into_any_element()));
                }
                if self.owner() {
                    out.push((false, ui::unless(button(t, "purge-marked", "Delete forever", Kind::Danger, online, cx.listener(|this, _, _, cx| this.purge_many(false, cx))), online, AWAY).w_full().px(em(4.)).into_any_element()));
                }
            }
            if self.owner() && !self.trash.is_empty() && self.unread.is_none() {
                out.push((true, ui::unless(button(t, "empty-trash", "Empty trash", Kind::Danger, online, cx.listener(|this, _, _, cx| this.purge_many(true, cx))), online, AWAY).w_full().into_any_element()));
            }
            return out;
        }
        if self.view == View::Shared {
            if let [e] = aim {
                let id = text(e, "id").to_string();
                out.push((true, button(t, "share-open", "Open", Kind::Primary, true, cx.listener(move |this, _, _, cx| this.open_share(&id, cx))).w_full().into_any_element()));
            }
            if self.whole["vault"].is_string() {
                out.push((false, button(t, "share-new", "New…", Kind::Plain, true, cx.listener(|this, _, _, cx| this.ask_new_share(None, cx))).w_full().px(em(4.)).into_any_element()));
            }
            out.push((false, button(t, "share-join", "Join with a code…", Kind::Plain, true, cx.listener(|this, _, _, cx| this.ask_join_share(cx))).w_full().px(em(4.)).into_any_element()));
            return out;
        }
        if aim.is_empty() {
            return out;
        }
        let one = aim.len() == 1;
        let file = one && !is_folder(&aim[0]);
        let write = self.can_write() && aim.iter().all(|e| e["saving"] != true);
        let act = |id: &'static str, label: &str, act: Act, cx: &mut Context<Self>| button(t, id, label.to_string(), Kind::Plain, true, cx.listener(move |this, _, w, cx| this.act(act.clone(), w, cx))).w_full().px(em(4.)).into_any_element();
        out.push((true, ui::unless(ui::frame(t, "side-download", "Download".into(), Kind::Primary, online, cx.listener(|this, _, _, cx| this.download(cx))), online, AWAY).w_full().child(icon("download", t.ink)).child("Download").into_any_element()));
        if file {
            let opened = aim[0].clone();
            out.push((false, ui::unless(button(t, "side-open", "Open a copy", Kind::Plain, online, cx.listener(move |this, _, _, cx| this.open_copy(&opened, cx))), online, AWAY).w_full().px(em(4.)).into_any_element()));
            let entry = aim[0].clone();
            let words = match entry["versions"].as_u64() { Some(n) if n > 1 => format!("{n} versions"), _ => "Version history".into() };
            out.push((false, button(t, "versions", words, Kind::Plain, true, cx.listener(move |this, _, _, cx| this.show_versions(&entry, cx))).w_full().px(em(4.)).into_any_element()));
        }
        if write {
            if one {
                out.push((false, act("side-rename", "Rename", Act::Rename, cx)));
            }
            out.push((false, act("side-move", "Move to…", Act::Move, cx)));
        }
        if one && !file && self.shared.is_none() && self.owner() && write {
            out.push((false, act("side-share", "Share…", Act::Share, cx)));
        }
        if online && !self.vaults_to().is_empty() {
            out.push((false, act("side-vault", "To another vault…", Act::ToVault, cx)));
        }
        if write {
            out.push((false, act("side-trash", "Move to trash", Act::Trash, cx)));
        }
        out
    }

    // -- a narrow window ----------------------------------------------------------------

    /// One column: the open folder, or the file that covers it.
    pub(super) fn one_column(&mut self, t: Theme, window: &mut Window, cx: &mut Context<Self>) -> El {
        let line = if self.transfer_line(t, cx).is_some() { 28. } else { 0. };
        let high = (self.height - self.bars.get() - BAR - FOOT - line).max(120.);
        if let Some(e) = self.large() {
            let title = columns::shorten(text(&e, "name"), self.width - 300., |s| self.wide(s, true, window));
            let part = (high * 0.45).clamp(130., 420.);
            let stage = self.stage(t, &e, size(self.width, part), window, cx);
            let buttons = self.stage_buttons(t, &e, true, cx);
            let side = self.details(t, 0., cx);
            let name = if self.names(Some(text(&e, "id"))) { self.name_field(t, cx) } else { div().flex_1().min_w(em(0.)).truncate().font_weight(FontWeight::SEMIBOLD).child(title).into_any_element() };
            let buttons = buttons.into_iter().skip(usize::from(self.width < 640. && self.has_picture(&e)));
            return div().flex_1().min_h(em(0.)).flex().flex_col()
                .child(bar(t).child(icon_button(t, "close-panel", "left", "Back to the folder", cx.listener(|this, _, _, cx| {
                    this.list.selected.clear();
                    this.refocus = true;
                    cx.notify()
                })).ml(em(-6.))).child(name).children(buttons))
                .child(div().h(em(part)).flex_none().flex().flex_col().child(stage))
                .child(div().flex_1().min_h(em(0.)).bg(t.panel).border_t_1().border_color(t.seam).child(side))
                .into_any_element();
        }
        let n = self.list.selected.len();
        let selecting = self.selecting;
        let found = self.list.found.is_some() && self.view == View::Files;
        let title = if selecting { format!("{n} selected") } else if found { files::matches(self.list.rows.len(), self.list.found.as_ref().and_then(|f| f["total"].as_u64())) + " on this device" } else if self.view == View::Files { self.folder_name() } else { self.view.title().into() };
        let acts = n > 0 || self.open_one().is_some() || self.view == View::Trash || self.view == View::Shared;
        let grid = self.grid;
        let body = if grid && self.naming.is_none() { self.tiles_view(t, self.width, high - parts::BAR, window, cx) } else {
            let list = self.last_column(t, high - parts::BAR, window, cx);
            let strip = self.uploading_strip(t);
            div().flex_1().min_h(em(0.)).flex().flex_col().children(strip).child(div().flex_1().min_h(em(0.)).flex().child(list)).into_any_element()
        };
        div().flex_1().min_h(em(0.)).flex().flex_col()
            .child(bar(t).child(map::spot(div().id("matches"), "matches", title.clone()).role(Role::Status).aria_label(title.clone()).flex_1().min_w(em(0.)).truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                .when(found && self.may_narrow(), |d| d.child(ui::check(t, "only-here", "Only in this folder", self.only_here, cx.listener(|this, _, _, cx| {
                    this.only_here = !this.only_here;
                    this.run_search(cx);
                    cx.notify();
                })).flex_none().text_size(em(12.))))
                .when(!self.list.rows.is_empty(), |d| d.child(button(t, "select", if selecting { "Done" } else { "Select" }, Kind::Plain, true, cx.listener(|this, _, _, cx| {
                    this.selecting = !this.selecting;
                    this.from_tiles = this.selecting;
                    this.list.selected.clear();
                    cx.notify();
                }))))
                .when(acts, |d| d.child(ui::square(t, "actions", "more", "Actions", true, cx.listener(|this, c: &gpui::ClickEvent, w, cx| this.open_actions(c.position(), w, cx)))))
                .child(self.picker(t, cx)))
            .child(div().flex_1().min_h(em(0.)).flex().flex_col().bg(t.panel).child(body))
            .into_any_element()
    }
}

/// The heading of a part of the details.
fn section_head(t: Theme, words: &str, more: Option<El>) -> El {
    head(t).child(div().flex_1().child(words.to_string())).children(more).into_any_element()
}

/// The properties, each on a line of its own with an etched one between.
fn properties(t: Theme, list: Vec<(&'static str, String)>) -> El {
    let list: Vec<_> = list.into_iter().filter(|x| !x.1.is_empty()).collect();
    let last = list.len().saturating_sub(1);
    div().px(em(12.)).pt(em(3.)).pb(em(4.)).flex().flex_col().children(list.into_iter().enumerate().map(|(i, (k, v))| {
        let d = div().flex().py(em(4.)).child(div().w(em(84.)).flex_none().text_color(t.dim).child(k)).child(match v.split_once(" (") {
            // How long ago it was shows when one rests on it.
            Some((at, ago)) if ago.ends_with(')') && matches!(k, "Modified" | "Deleted") => div().id(k).flex_1().min_w(em(0.)).tooltip(ui::tip(ago.trim_end_matches(')').to_string())).child(at.to_string()).into_any_element(),
            _ => div().flex_1().min_w(em(0.)).child(v).into_any_element(),
        });
        if i < last { etched(d) } else { d }
    })).into_any_element()
}

/// Keys two beside each other, and those over the whole width alone. One
/// that has no partner takes the width, too.
fn pairs(keys: Vec<(bool, El)>) -> Vec<El> {
    let mut out: Vec<El> = Vec::new();
    let mut left: Option<El> = None;
    for (whole, key) in keys {
        if whole {
            out.extend(left.take());
            out.push(key);
        } else if let Some(first) = left.take() {
            out.push(div().flex().gap(em(8.)).child(div().flex_1().min_w(em(0.)).child(first)).child(div().flex_1().min_w(em(0.)).child(key)).into_any_element());
        } else {
            left = Some(key);
        }
    }
    out.extend(left);
    out
}

/// A picture fills its tile. A document is a sheet that starts below the
/// upper edge, and a video has the sign of a player.
pub(super) fn thumbnail(t: Theme, e: &Value, p: std::sync::Arc<gpui::Image>, wide: f32, high: f32) -> El {
    if e["media"] == "pdf-previews" {
        return div().size_full().flex().flex_col().items_center().pt(em(12.)).child(img(p).w(em((wide * 0.66).round())).flex_none()).into_any_element();
    }
    let mut picture = img(p).w(em(wide)).h(em(high)).flex_none().object_fit(gpui::ObjectFit::Cover).rounded_t(em(3.));
    picture.style().aspect_ratio = Some(wide / high);
    div().relative().size_full().child(picture)
        .when(e["media"] == "video-poster", |d| d.child(div().absolute().inset_0().flex().items_center().justify_center()
            .child(div().size(em(24.)).rounded_full().bg(theme::white(0.92)).flex().items_center().justify_center().child(gpui::svg().path("play").size(em(12.)).text_color(t.ink)))))
        .into_any_element()
}

/// The shadow that the bar above throws on the stage.
fn shade() -> gpui::Div {
    div().absolute().top_0().left_0().right_0().h(em(8.)).bg(theme::pour((theme::black(0.14), theme::black(0.))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enlarge_always_shows_it_larger() {
        let room = size(400., 300.);
        // A small one shows as it is, and a large one fits.
        assert_eq!(fits(size(100., 50.), room), (size(100., 50.), size(160., 80.)));
        assert_eq!(fits(size(4000., 3000.), room), (size(400., 300.), size(4000., 3000.)));
        assert_eq!(fits(size(500., 375.), room), (size(400., 300.), size(640., 480.)));
    }
}
