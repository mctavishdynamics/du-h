//! The lower half: one column for each folder from the vault to the open one,
//! or one column with what was found.

use super::*;

/// The least width of a name beside the modified time, twelve times the text.
const NAME: f32 = 156.;
const TIME: f32 = 136.;
const SIZE: f32 = 68.;
const PLACE: f32 = 168.;
const STRIP: f32 = 76.;
/// The least width of the open folder.
const LAST: f32 = 260.;

/// A name that fits into `room`, cut in its middle: its end tells photos of
/// one day apart.
pub(super) fn shorten(name: &str, room: f32, width: impl Fn(&str) -> f32) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    if width(name) <= room {
        return name.to_string();
    }
    let parts: Vec<&str> = name.graphemes(true).collect();
    let cut = |keep: usize| {
        let end = (keep / 2).max(keep.min(9));
        format!("{}…{}", parts[..keep - end].concat(), parts[parts.len() - end..].concat())
    };
    let (mut fits, mut wide) = (0, parts.len());
    while wide - fits > 1 {
        let half = (fits + wide) / 2;
        if width(&cut(half)) <= room { fits = half } else { wide = half }
    }
    cut(fits)
}

impl Drive {
    pub(super) fn column_width(&self) -> f32 {
        if self.tight() { 210. } else { 236. }
    }

    /// The folders above the open one, from the vault down.
    pub(super) fn above(&self) -> Vec<(String, String)> {
        if self.view != View::Files || self.list.found.is_some() || self.slim() {
            return Vec::new();
        }
        let root = text(&self.vault, "root").to_string();
        let way: Vec<(String, String)> = if self.list.ready() {
            self.list.listing["path"].as_array().into_iter().flatten().map(|c| (text(c, "name").into(), text(c, "id").into())).collect()
        } else {
            self.folders.path(&self.list.folder)
        };
        if way.is_empty() {
            return Vec::new();
        }
        let mut out = vec![(self.title(), root)];
        out.extend(way);
        out.pop();
        out
    }

    /// The width of the open column.
    fn last_width(&self) -> f32 {
        (self.width - self.above().len() as f32 * (self.column_width() + 1.)).max(LAST)
    }

    /// Reads the folders above the open one, those that are not here yet or
    /// all of them.
    pub(super) fn load_shelves(&mut self, all: bool, cx: &mut Context<Self>) {
        for (_, id) in self.above() {
            if !all && self.shelves.contains_key(&id) || !self.shelving.insert(id.clone()) {
                continue;
            }
            self.ask(Self::view_change("folder", json!({"id": id})), cx, move |this, r, _| {
                this.shelving.remove(&id);
                if let Ok(v) = r {
                    this.shelves.insert(id, v);
                }
            });
        }
    }

    /// The new name shows in the column before, too, until that is read again.
    pub(super) fn rename_shelved(&mut self, id: &str, name: &str) {
        for shelf in self.shelves.values_mut() {
            for e in shelf["entries"].as_array_mut().into_iter().flatten().filter(|e| text(e, "id") == id) {
                e["name"] = json!(name);
            }
        }
    }

    pub(super) fn shelf(&self, id: &str) -> Vec<Value> {
        let mut rows = self.shelves.get(id).and_then(|v| v["entries"].as_array().cloned()).unwrap_or_default();
        list::order(&mut rows, self.list.sort, &self.list.facts);
        rows
    }

    pub(super) fn columns(&mut self, t: Theme, low: f32, window: &mut Window, cx: &mut Context<Self>) -> El {
        let above = self.above();
        let n = above.len();
        if std::mem::take(&mut self.to_end) {
            self.columns_scroll.scroll_to_item(n);
        }
        let next: Vec<String> = above.iter().skip(1).map(|x| x.1.clone()).chain([self.list.folder.clone()]).collect();
        let shelves: Vec<El> = above.into_iter().zip(next).enumerate().map(|(depth, ((name, id), next))| self.shelf_column(t, depth, name, id, next, cx)).collect();
        div().id("columns").size_full().flex().overflow_x_scroll().track_scroll(&self.columns_scroll).bg(t.panel)
            .children(shelves)
            .child(self.last_column(t, low, window, cx))
            .into_any_element()
    }

    /// The column of a folder above the open one.
    fn shelf_column(&mut self, t: Theme, depth: usize, name: String, id: String, next: String, cx: &mut Context<Self>) -> El {
        let known = self.shelves.contains_key(&id);
        let rows = self.shelf(&id);
        let count = rows.len();
        let scroll = self.scrolls.entry(id.clone()).or_default().clone();
        let to = rows.iter().position(|e| text(e, "id") == next);
        // The way to the open folder is in view when it was not yet.
        if known && self.shown_way.insert(depth, next.clone()).as_ref() != Some(&next) && let Some(i) = to {
            scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
        let head_name = name.clone();
        let body: El = if !known {
            skeleton(t).into_any_element()
        } else {
            uniform_list(SharedString::from(format!("shelf-{depth}")), count, cx.processor(move |this, range: Range<usize>, _, cx| {
                range.filter_map(|i| rows.get(i).map(|e| this.shelf_row(t, depth, i, e, text(e, "id") == next, cx))).collect::<Vec<_>>()
            })).track_scroll(&scroll).flex_1().into_any_element()
        };
        div().id(SharedString::from(format!("column-{depth}"))).role(Role::List).aria_label(name).w(em(self.column_width() + 1.)).flex_none().h_full().flex().flex_col().border_r_1().border_color(t.seam)
            .child(head(t).child(div().flex_1().min_w(em(0.)).truncate().child(head_name)).when(known, |d| d.child(div().flex_none().font_weight(FontWeight::NORMAL).child(count.to_string()))))
            .child(body)
            .into_any_element()
    }

    fn shelf_row(&self, t: Theme, depth: usize, i: usize, e: &Value, way: bool, cx: &mut Context<Self>) -> El {
        let id: SharedString = format!("in-{depth}-{i}").into();
        let name = text(e, "name").to_string();
        let (folder, entry) = (is_folder(e), e.clone());
        let base = map::spot(div().id(id.clone()), id, name.clone()).role(Role::ListItem).aria_label(if folder { format!("Folder {name}") } else { name.clone() }).cursor_pointer();
        let base = if self.names(Some(text(e, "id"))) { base } else { self.carries(base, e) };
        let base = if folder { let base = self.takes(base, text(e, "id"), t, cx); self.opens_under(base, text(e, "id").into(), cx) } else { base };
        // Only a problem shows here.
        let bad = if folder { None } else { self.evidence(e).into_iter().enumerate().find(|(_, f)| matches!(f.mark, Mark::Failed)) };
        base.map(|d| line_of(t, d, if way { Lit::Way } else { Lit::Off }, false, i % 2 == 1))
            .on_click(cx.listener(move |this, c: &gpui::ClickEvent, w, cx| {
                let id = text(&entry, "id").to_string();
                let again = c.click_count() > 1;
                let other = !this.clicked.is_empty() && this.clicked != id;
                if again && other && c.click_count() == 2 {
                    return;
                }
                // Those after it are for what is there now.
                let again = again && !other;
                this.clicked = id.clone();
                if is_folder(&entry) {
                    if this.list.folder != id {
                        this.open_folder(&id, w, cx);
                    } else {
                        // What is open already shows itself again.
                        this.list.selected.clear();
                        this.from_tiles = false;
                        cx.notify();
                    }
                } else if again {
                    this.open(&entry, w, cx);
                } else {
                    let parent = text(&entry, "parent").to_string();
                    let parent = if parent.is_empty() { this.above().get(depth).map(|x| x.1.clone()).unwrap_or_default() } else { parent };
                    this.open_folder(&parent, w, cx);
                    this.list.show(&id);
                }
            }))
            .child(icon(ui::kind_icon(e), if way { t.text } else { t.mark }))
            .map(|d| if self.names(Some(text(e, "id"))) { d.child(self.name_field(t, cx)) } else { d.child(div().flex_1().min_w(em(0.)).truncate().child(name)) })
            .when_some(bad, |d, (n, f)| d.child(ui::glyph(t, n, f.mark, false, 10.)))
            .when(folder, |d| d.child(gpui::svg().path("next").size(em(14.)).flex_none().text_color(if way { t.text } else { t.mark })))
            .into_any_element()
    }

    /// Whether the evidence, the time and, of what was found, the folder
    /// have a column of their own beside the name.
    fn cells(&self) -> (bool, bool, bool) {
        let found = self.list.found.is_some() && self.view != View::Shared;
        let place = if found { 120. } else { 0. };
        let mut room = self.last_width() - 24. - 24. - SIZE - 12. - place;
        let strip = room - STRIP - 12. >= 110.;
        if strip {
            room -= STRIP + 12.;
        }
        let dated = room - TIME - 12. >= NAME;
        (strip, dated, found && dated && room + place - TIME - 12. - PLACE - 12. >= NAME)
    }

    /// The open folder, or what was found.
    pub(super) fn last_column(&mut self, t: Theme, low: f32, window: &mut Window, cx: &mut Context<Self>) -> El {
        let n = self.list.rows.len();
        let focused = self.list_focus.is_focused(window);
        let new = self.names(None) && self.view == View::Files;
        let body: El = if let Some(e) = self.instead(t, cx) {
            if new { div().flex_1().into_any_element() } else { e }
        } else {
            self.page_rows = ((low - parts::HEAD) / 24.) as usize;
            uniform_list("rows", n, cx.processor(move |this, range: Range<usize>, window, cx| {
                this.want(range.clone(), cx);
                range.map(|i| this.row(t, i, focused, window, cx)).collect::<Vec<_>>()
            })).track_scroll(&self.scroll).flex_1().into_any_element()
        };
        let label = if self.list.found.is_some() && self.view == View::Files { "Search results" } else { self.view.title() };
        div().id("files").role(Role::ListBox).aria_label(label)
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(Self::list_key))
            .on_hover(cx.listener(|this, on: &bool, _, cx| this.points(0, *on, cx)))
            .when(self.can_add(), |d| d.drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(t.hover)))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, _, cx| this.dropped(dropped.0.to_vec(), cx)))
            .on_click(cx.listener(|this, _, w, cx| w.focus(&this.list_focus.clone(), cx)))
            .flex_1().min_w(em(LAST)).h_full().flex().flex_col()
            .child(self.last_head(t, window, cx))
            .when(new, |d| d.child(div().map(|d| line_of(t, d, Lit::On, false, false)).child(icon("folder", t.text)).child(self.name_field(t, cx))))
            .child(div().flex_1().min_h(em(0.)).flex().flex_col().when(self.searching, |d| d.opacity(0.6)).child(body))
            .into_any_element()
    }

    /// The pointer came over the columns or the tiles, or left them. While it
    /// is over one of them no row moves.
    pub(super) fn points(&mut self, which: usize, on: bool, cx: &mut Context<Self>) {
        self.over[which] = on;
        if self.list.point(self.over.contains(&true)) {
            cx.notify();
        }
    }

    /// The heading of the open column sorts it.
    fn last_head(&self, t: Theme, window: &Window, cx: &mut Context<Self>) -> El {
        let n = self.list.rows.len();
        let found = self.list.found.is_some();
        let sorts = !matches!(self.view, View::Trash | View::Shared);
        let (_, dated, placed) = self.cells();
        let name = match self.view { View::Files if found => "Results".to_string(), View::Files => self.folder_name(), v => v.title().to_string() };
        let room = self.last_width() - 24. - 40. - if sorts { SIZE + 12. + if dated { TIME + 12. } else { 0. } } else { 0. } - if placed { PLACE + 12. } else { 0. };
        let name = shorten(&name, room.max(40.), |s| self.wide(s, true, window) * 12. / 13.);
        let known = self.list.ready() || found;
        let gone = self.view == View::Trash && placed;
        head(t)
            .child(if sorts { self.sorter(t, "by-name", &name, By::Name, cx) } else { div().child(name).into_any_element() })
            .child(div().flex_1().font_weight(FontWeight::NORMAL).when(known, |d| d.child(n.to_string())))
            .when(placed, |d| d.child(div().w(em(PLACE)).ml(em(4.)).child("Folder")))
            .when(gone, |d| d.child(div().w(em(TIME)).ml(em(4.)).flex().justify_end().child("In the trash")).child(div().w(em(SIZE)).ml(em(4.)).flex().justify_end().child("Size")))
            .when(sorts && dated, |d| d.child(div().w(em(TIME)).ml(em(4.)).flex().justify_end().child(self.sorter(t, "by-time", "Modified", By::Time, cx))))
            .when(sorts, |d| d.child(div().w(em(SIZE)).ml(em(4.)).flex().justify_end().child(self.sorter(t, "by-size", "Size", By::Size, cx))))
            .into_any_element()
    }

    /// A heading that sorts by its column.
    fn sorter(&self, t: Theme, id: &'static str, label: &str, by: By, cx: &mut Context<Self>) -> El {
        let mine = self.list.order().filter(|o| o.0 == by).map(|o| o.1);
        let arrow = match mine { Some(true) => " ↓", Some(false) if by != By::Name => " ↑", Some(false) if self.list.found.is_some() => " ↑", _ => "" };
        let what = files::by_words(by);
        let spoken = match mine { Some(true) => format!("Sort by {what}, now downwards"), Some(false) => format!("Sort by {what}, now upwards"), None => format!("Sort by {what}") };
        map::spot(div().id(id), id, spoken.clone()).role(Role::Button).aria_label(spoken).tab_index(0).cursor_pointer().whitespace_nowrap()
            .ml(em(-5.)).mr(em(-5.)).px(em(4.)).h(em(20.)).flex().items_center().rounded(em(4.)).border_1().border_color(gpui::transparent_black())
            .focus_visible(move |s| ui::ring(s, t.text)).hover(|s| s.bg(theme::white(0.09)))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.sort_by(by, cx)
            }))
            .child(format!("{label}{arrow}"))
            .into_any_element()
    }

    /// A row of the open column.
    fn row(&self, t: Theme, i: usize, focused: bool, window: &Window, cx: &mut Context<Self>) -> El {
        let Some(e) = self.list.rows.get(i) else { return div().h(em(24.)).into_any_element() };
        let (strip, dated, placed) = self.cells();
        let (folder, coming) = (is_folder(e), is_job(e));
        let (trash, share) = (self.view == View::Trash, text(e, "kind") == "share");
        let on = self.list.selected.contains(text(e, "id"));
        let block = on && i > 0 && self.list.rows.get(i - 1).is_some_and(|b| self.list.selected.contains(text(b, "id")));
        let flags = if folder || coming || trash || share { Vec::new() } else { self.evidence(e) };
        let f = self.list.facts.get(&key(e));
        let bytes = if trash { e["size"].as_u64() } else { f.and_then(|f| f["size"].as_u64()) }.map(ui::size).unwrap_or_default();
        let at = f.and_then(|f| f["mtimeMs"].as_i64()).map(|m| ui::time(m / 1000)).unwrap_or_default();
        let naming = self.names(Some(text(e, "id")));
        let place = if placed { None } else { self.place_words(e) };
        let room = self.last_width() - 24. - 24. - if share { 120. } else { SIZE + 12. + if dated { TIME + 12. } else { 0. } + if strip { STRIP + 12. } else { 0. } + if placed { PLACE + 12. } else { 0. } };
        let whole = text(e, "name").to_string();
        let name = shorten(&whole, room.max(60.), |s| self.wide(s, on, window));
        let dim = if on { t.soft } else { t.dim };
        let cut = name != whole;
        self.item(t, ("row", i).into(), i, true, focused, self.spoken(e, &flags), cx)
            .map(|d| line_of(t, d, if on { Lit::On } else { Lit::Off }, block, i % 2 == 1))
            .when(focused && self.list.cursor == i && window.last_input_was_keyboard(), |d| ui::ring(d, t.text))
            .when(coming, |d| d.text_color(t.dim))
            .child(icon(if share { "people" } else if coming { "upload" } else { ui::kind_icon(e) }, if on { t.text } else { t.mark }))
            .map(|d| if naming { d.child(self.name_field(t, cx)) } else {
                d.child(div().flex_1().min_w(em(0.)).flex().items_center().gap(em(8.))
                    .child(div().id(("name", i)).flex_none().max_w_full().truncate().when(cut, |d| d.tooltip(ui::tip(whole.clone()))).child(name))
                    .when(e["saving"] == true, |d| d.child(div().text_color(dim).text_size(em(12.)).child("Saving")))
                    .children(self.moving(t, i, e))
                    .children(e["within"].as_str().map(|w| div().flex_none().text_color(dim).text_size(em(12.)).child(format!("in its {w}"))))
                    .when(files::conflicts(e), |d| d.child(files::badge(t, ("conflict", i), "conflict", Some(files::CONFLICT))))
                    .when(e["similar"] == true, |d| d.child(files::badge(t, ("similar", i), "similar names", None)))
                    // The name keeps its room; the place gives way first.
                    .when_some(place, |d, words| d.child(div().min_w(em(0.)).flex_shrink(1000.).truncate().text_color(dim).text_size(em(12.)).font_weight(FontWeight::NORMAL).child(words))))
            })
            .when(coming, |d| d.child(self.coming_state(t, i, &e["job"])))
            .when(!coming && !naming, |d| d
                .when(strip && !flags.is_empty(), |d| d.child(div().w(em(STRIP)).ml(em(4.)).flex_none().child(ui::strip(t, &flags, false))))
                .when(placed && !share, |d| {
                    let (from, name) = (self.folder_of(e), self.folder_of(e).rsplit('/').next().unwrap_or("").to_string());
                    d.child(div().id(("place", i)).w(em(PLACE)).ml(em(4.)).flex_none().truncate().text_size(em(12.)).font_weight(FontWeight::NORMAL).text_color(dim).when(from != name, |d| d.tooltip(ui::tip(from))).child(name))
                })
                .when(share, |d| d.child(div().flex_none().flex().items_center().gap(em(8.)).text_size(em(12.)).font_weight(FontWeight::NORMAL).text_color(dim).when(e["bad"] == true, |d| d.child(ui::lamp(t.pending))).child(text(e, "note").to_string())))
                .when(trash && placed, |d| d.child(div().w(em(TIME)).ml(em(4.)).flex_none().flex().justify_end().text_size(em(12.)).font_weight(FontWeight::NORMAL).text_color(dim).child(days_left(e))))
                .when(dated && !folder && !trash && !share, |d| d.child(div().w(em(TIME)).ml(em(4.)).flex_none().flex().justify_end().text_size(em(12.)).font_weight(FontWeight::NORMAL).text_color(dim).child(at)))
                .when(!folder && !share || trash, |d| d.child(div().w(em(SIZE)).ml(em(4.)).flex_none().flex().justify_end().text_size(em(12.)).font_weight(FontWeight::NORMAL).text_color(dim).child(bytes)))
                .when(folder && !trash || share, |d| d.child(gpui::svg().path("next").size(em(14.)).flex_none().text_color(if on { t.text } else { t.mark }))))
            .into_any_element()
    }

    /// How far a file on its way is, or why it stopped.
    fn coming_state(&self, t: Theme, i: usize, j: &Value) -> El {
        let (size, done) = (j["size"].as_u64().unwrap_or(0), j["confirmedBytes"].as_u64().unwrap_or(0));
        let words = files::stopped_words(j);
        let moves = text(j, "state") == "transferring" && size > 0;
        div().id(("coming", i)).min_w(em(0.)).flex_shrink(1.).flex().items_center().gap(em(8.)).text_size(em(12.)).tooltip(ui::tip(words.clone()))
            .map(|d| if moves {
                d.child(ui::meter(t, done as f32 / size as f32, None).w(em(56.)).flex_none()).child(div().w(em(30.)).flex().justify_end().text_color(t.text).child(format!("{}%", done * 100 / size)))
            } else {
                d.when(transfers::is_stuck(j), |d| d.child(ui::lamp(if text(j, "state") == "failed" { t.failure } else { t.pending }))).child(div().min_w(em(0.)).truncate().child(words))
            })
            .into_any_element()
    }

    /// The way to the folder that holds an item, without the vault.
    pub(super) fn folder_of(&self, e: &Value) -> String {
        let p = text(e, "path");
        let folder = if self.view == View::Trash { text(e, "from") } else { p.strip_suffix(text(e, "name")).unwrap_or(p) }.trim_matches('/');
        if folder.is_empty() { self.title() } else { folder.to_string() }
    }

    /// Where a found, recent or trashed item is and since when.
    pub(super) fn place_words(&self, e: &Value) -> Option<String> {
        if self.view == View::Trash {
            return Some(format!("{}, {}", self.folder_of(e), days_left(e)));
        }
        if self.list.found.is_none() || self.view == View::Shared {
            return None;
        }
        let folder = self.folder_of(e);
        // A recent file also says when it came and from where.
        Some(match e["at"].as_i64() {
            Some(at) => format!("{folder}, {}{}", ui::ago(at), e["device"].as_str().map(|d| format!(" from {d}")).unwrap_or_default()),
            None => match self.list.facts.get(&key(e)).and_then(|f| f["mtimeMs"].as_i64()) {
                Some(ms) if self.view == View::Files => format!("{folder}, {}", ui::ago(ms / 1000)),
                _ => folder,
            },
        })
    }
}

/// How long an item stays in the trash.
fn days_left(e: &Value) -> String {
    match e["daysLeft"].as_u64().unwrap_or(0) {
        0 => "past its 30 days".into(),
        n => format!("{} left", ui::plural(n as usize, "day")),
    }
}

/// What shows until a folder was read.
pub(super) fn skeleton(_: Theme) -> gpui::Div {
    div().flex_1().flex().flex_col().children((0..5).map(|i| div().h(em(24.)).flex_none().px(em(12.)).flex().items_center().child(div().h(em(8.)).w(em(150. - 18. * (i % 3) as f32)).rounded(em(4.)).bg(theme::black(0.12)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_keeps_its_end() {
        let wide = |s: &str| s.chars().count() as f32;
        assert_eq!(shorten("IMG_1532.jpg", 20., wide), "IMG_1532.jpg");
        assert_eq!(shorten("IMG_20260704_181500_1532.jpg", 20., wide), "IMG_202607…_1532.jpg");
        assert_eq!(shorten("abcdefghijklmnop", 5., wide), "…mnop");
    }
}
