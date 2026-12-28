//! What is always there: the bar at the top with the way, the bar at the
//! foot with the places as tabs, and between them the halves or a page.

use super::*;
use super::browse::Act;

/// The height of the bar at the foot, with the seam above it.
pub(super) const FOOT: f32 = 45.;
/// The room of the divider between the halves, with both its seams.
const DIVIDER: f32 = 10.;
/// The least heights of the columns and of what is above them.
const LOW: f32 = 120.;
const HIGH: f32 = 168.;
/// The radius of an open tab, and the lip that it grows out of.
const ROUND: f32 = 12.;
const LIP: f32 = 5.;
/// How long the pointer rests on a tab until a look into it shows.
const REST: Duration = Duration::from_millis(280);

/// A small look into a place that is not open.
pub(super) struct Peek {
    pub view: View,
    /// It shows; before that the pointer only rests.
    pub shows: bool,
    /// The pointer is in it.
    held: bool,
    /// The left edge of its tab.
    left: f32,
    pub items: Vec<Value>,
    pub total: Option<usize>,
    number: usize,
}

/// The divider, while the pointer carries it.
struct Divides;

impl Render for Divides {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Drive {
    /// The bars show: a vault is open and may be seen.
    pub(super) fn foot(&self) -> bool {
        self.phase == Phase::Open && !self.undecided() && !self.outdated()
    }

    /// There is less room for the labels and the columns.
    pub(super) fn tight(&self) -> bool {
        self.width <= 1060.
    }

    pub(super) fn details_width(&self) -> f32 {
        if self.tight() { 264. } else { 300. }
    }

    /// The heights of the upper half and of the columns.
    pub(super) fn halves(&self) -> (f32, f32) {
        let room = (self.height - self.bars.get() - BAR - FOOT - DIVIDER).max(LOW + HIGH);
        let most = (room - HIGH).max(LOW);
        let low = match self.low { Some(low) => low, None => 282_f32.min(self.height * 0.45) }.clamp(LOW, most);
        (room - low, low)
    }

    /// The place of the open page among the tabs.
    fn tab_of(&self) -> Option<View> {
        match self.view {
            View::Files if self.list.found.is_some() => None,
            View::Files if self.shared.is_some() => Some(View::Shared),
            View::Files | View::Recent | View::Shared | View::Trash => Some(self.view),
            _ => None,
        }
    }

    // -- the bar at the top -----------------------------------------------------------

    pub(super) fn top_bar(&self, t: Theme, window: &Window, cx: &mut Context<Self>) -> El {
        let write = self.can_add();
        let narrow = self.slim();
        let new = cx.listener(|this: &mut Self, _: &gpui::ClickEvent, w: &mut Window, cx: &mut Context<Self>| this.name_new(w, cx));
        bar(t).child(self.ways(t, cx))
            .child(self.path(t, cx))
            .child(self.search_box(t, window, cx))
            .child(ui::unless(if self.tight() {
                ui::square(t, "new-folder", "new-folder", "New folder", write, new)
            } else {
                ui::frame(t, "new-folder", "New folder".into(), Kind::Plain, write, new).child(icon("new-folder", t.ink)).child("New folder")
            }, write, self.cannot_add()))
            .child(ui::unless(ui::frame(t, "upload", "Upload".into(), Kind::Primary, write, cx.listener(|this, c: &gpui::ClickEvent, w, cx| {
                this.open_upload(c.position() + gpui::point(px(-60. * this.scale), px(20. * this.scale)), w, cx)
            })).when(narrow, |d| d.px(em(8.))).child(icon("upload", t.ink)).child("Upload"), write, self.cannot_add()))
            .into_any_element()
    }

    /// Back and Forward, before the way.
    fn ways(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let way = |id: &'static str, icon_name: &'static str, label: &'static str, back: bool, cx: &mut Context<Self>| {
            ui::frame(t, id, label.into(), Kind::Quiet, self.trail.leads(back), cx.listener(move |this, _, w, cx| this.travel(back, w, cx)))
                .w(em(28.)).px(em(0.)).tooltip(ui::tip(label)).child(icon(icon_name, t.text))
        };
        div().flex_none().flex().ml(em(-6.))
            .child(way("back-way", "left", "Back", true, cx)).child(way("forward-way", "right", "Forward", false, cx)).into_any_element()
    }

    /// The vault and the open folder always show; a long way between them
    /// folds into a menu. Long names give way, the last one least.
    fn path(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let whole = |words: String| div().flex_1().min_w(em(0.)).truncate().font_weight(FontWeight::SEMIBOLD)
            .child(map::spot(div().id("where"), "where", words.clone()).role(Role::Heading).aria_label(words.clone()).truncate().child(words)).into_any_element();
        if self.view != View::Files {
            return whole(self.view.title().into());
        }
        if self.list.found.is_some() {
            let q = self.fields.search.read(cx).text();
            let at = if self.only_here && self.may_narrow() { format!(" in {}", self.folder_name()) } else { String::new() };
            return whole(format!("Results for “{}”{at}", q.trim()));
        }
        let mut crumbs = vec![(self.title(), text(&self.vault, "root").to_string())];
        if self.list.ready() {
            crumbs.extend(self.list.listing["path"].as_array().into_iter().flatten().map(|c| (text(c, "name").into(), text(c, "id").into())));
        } else {
            // The path of a folder that is still being read is known.
            crumbs.extend(self.folders.path(&self.list.folder));
        }
        let last = crumbs.len() - 1;
        let most = if self.slim() { 1 } else if self.tight() { 2 } else { 4 };
        let folded: Vec<(String, String)> = if last > most { crumbs.drain(1..last).collect() } else { Vec::new() };
        let last = crumbs.len() - 1;
        let arrow = || gpui::svg().path("next").size(em(14.)).flex_none().text_color(t.mark.opacity(0.75));
        let mut path = div().flex_1().min_w(em(0.)).flex().items_center().overflow_hidden();
        if self.shared.is_some() {
            path = path.child(button(t, "to-shared", "Shared", Kind::Quiet, true, cx.listener(|this, _, _, cx| this.go(View::Shared, cx))).px(em(4.)).h(em(24.))).child(arrow());
        }
        if let Some(q) = self.trail.searched() {
            let words = format!("Results for “{q}”");
            path = path.child(ui::frame(t, "results", words.clone().into(), Kind::Quiet, true, cx.listener(|this, _, w, cx| this.travel(true, w, cx)))
                .h(em(24.)).px(em(4.)).min_w(em(30.)).max_w(em(200.)).flex_shrink(8.).child(div().min_w(em(0.)).truncate().child(words))).child(arrow());
        }
        for (i, (name, id)) in crumbs.into_iter().enumerate() {
            if i > 0 {
                path = path.child(arrow());
            }
            if i == 1 && !folded.is_empty() {
                let folded = folded.clone();
                path = path
                    .child(button(t, "crumbs-more", "…", Kind::Quiet, true, cx.listener(move |this, c: &gpui::ClickEvent, w, cx| {
                        this.open_path(c.position() + gpui::point(px(-20. * this.scale), px(20. * this.scale)), &folded, w, cx)
                    })).aria_label("Folders between").px(em(4.)).h(em(24.)))
                    .child(arrow());
            }
            let into = id.clone();
            path = path.child(
                self.takes(ui::frame(t, ("crumb", i), name.clone().into(), Kind::Quiet, true, cx.listener(move |this, _, w, cx| this.open_folder(&id, w, cx))), &into, t, cx)
                    .h(em(24.))
                    .px(em(4.))
                    .min_w(em(30.))
                    .flex_shrink(if i == last { 1. } else { 8. })
                    .justify_start()
                    .when(i == last, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(div().min_w(em(0.)).truncate().child(name)),
            );
        }
        path.into_any_element()
    }

    /// The name of the open folder.
    pub(super) fn folder_name(&self) -> String {
        let listed = self.list.listing["path"].as_array().and_then(|p| p.last()).map(|c| text(c, "name").to_string());
        listed.or_else(|| self.folders.path(&self.list.folder).last().map(|x| x.0.clone())).unwrap_or_else(|| self.title())
    }

    fn search_box(&self, t: Theme, window: &Window, cx: &mut Context<Self>) -> El {
        let field = self.fields.search.read(cx);
        let (typed, focus) = (!field.text().is_empty(), field.focus_handle_of());
        let focused = focus.is_focused(window);
        div().id("search-box").flex_none().w(em(if self.slim() { 140. } else if self.tight() { 168. } else { 216. })).h(em(28.)).pl(em(8.)).flex().items_center().gap(em(8.)).overflow_hidden()
            .rounded(em(4.)).border_1().border_color(t.edge).bg(t.well).shadow(vec![theme::sunk()]).cursor_text()
            .when(focused, |d| ui::ring(d.bg(gpui::rgb(0x434343)), t.text))
            .on_click(move |_, w, cx| w.focus(&focus, cx))
            .child(icon("search", t.mark))
            .child(div().flex_1().min_w(em(0.)).child(self.fields.search.clone()))
            .when(!typed && !focused, |d| d.child(div().flex_none().pr(em(8.)).text_color(t.dim).child("/")))
            .when(typed, |d| d.child(icon_button(t, "clear", "close", "End the search", cx.listener(|this, _, _, cx| {
                this.fields.search.update(cx, |f, cx| f.set("", None, cx));
                this.refocus = true;
                cx.notify();
            })).w(em(26.)).h(em(26.))))
            .into_any_element()
    }

    // -- the bar at the foot ----------------------------------------------------------

    pub(super) fn foot_bar(&self, t: Theme, window: &Window, cx: &mut Context<Self>) -> El {
        let open = self.tab_of();
        let narrow = self.slim();
        let tabs = [("root", View::Files, "vault"), ("nav-recent", View::Recent, "recent"), ("nav-shared", View::Shared, "people"), ("nav-trash", View::Trash, "trash")];
        let edge = if narrow { 0. } else { ROUND };
        let mut left = edge;
        let mut row = div().flex().flex_none().h_full().pl(em(edge)).when(narrow, |d| d.w_full());
        for (id, view, sign) in tabs {
            // While a shared folder is on screen, this one leads home.
            let id = if view == View::Files && self.shared.is_some() { "own" } else { id };
            let words = view.title();
            let wide = if narrow { self.width / 5. } else { self.wide(words, true, window) + 2. * 16. + 16. };
            row = row.child(self.place_tab(t, id, view, sign, wide, left, open == Some(view), cx));
            left += wide;
        }
        let strip = div().id("foot").role(Role::Navigation).aria_label("Places").relative().flex_none().h(em(FOOT)).w_full().flex().items_center().bg(t.strip())
            .child(div().absolute().top_0().left_0().right_0().h(em(LIP)).bg(t.panel).border_t_1().border_color(t.seam))
            .child(div().absolute().top(em(LIP)).left_0().right_0().h(px(1.)).bg(theme::white(0.13)))
            .child(div().absolute().top(em(LIP + 1.)).left_0().right_0().h(em(4.)).bg(theme::pour((theme::black(0.12), theme::black(0.)))))
            .child(row);
        if narrow {
            let more = self.view == View::Transfers || self.view.is_settings();
            return strip.child(div().absolute().right_0().top_0().h_full().w(em(self.width / 5.)).child(self.more_tab(t, more, cx))).into_any_element();
        }
        strip.child(div().flex_1().min_w(em(0.)))
            .child(div().flex().items_center().gap(em(4.)).pt(em(LIP)).pr(em(8.)).min_w(em(0.)).flex_shrink(1.)
                .children(self.attention(t, cx))
                .child(self.transfer_status(t, cx))
                .when(self.width >= 1000., |d| d.child(self.space_status(t, cx)))
                .child(self.foot_link(t, "nav-settings", "Settings", self.view.is_settings(), cx.listener(|this, _, _, cx| this.go(View::Settings, cx))).child(icon("settings", t.text)).child("Settings"))
                .child(self.foot_link(t, "nav-lock", "Lock", false, cx.listener(|this, _, w, cx| this.ask_lock(w, cx))).child(icon("lock", t.text)).child("Lock")))
            .into_any_element()
    }

    /// The width of a word in the size of the text.
    pub(super) fn wide(&self, s: &str, bold: bool, window: &Window) -> f32 {
        let mut font = gpui::font("Inter");
        if bold {
            font.weight = FontWeight::SEMIBOLD;
        }
        let run = gpui::TextRun { len: s.len(), font, color: gpui::black(), background_color: None, underline: None, strikethrough: None };
        f32::from(window.text_system().shape_line(s.to_string().into(), px(ui::BASE * self.scale), &[run], None).width()) / self.scale
    }

    fn foot_link(&self, t: Theme, id: &'static str, label: impl Into<SharedString>, on: bool, click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static) -> gpui::Stateful<gpui::Div> {
        ui::frame(t, id, label.into(), Kind::Quiet, true, click).px(em(8.)).when(on, |d| d.bg(theme::black(0.18)).font_weight(FontWeight::SEMIBOLD))
    }

    #[allow(clippy::too_many_arguments)]
    fn place_tab(&self, t: Theme, id: &'static str, view: View, sign: &'static str, wide: f32, left: f32, on: bool, cx: &mut Context<Self>) -> El {
        let name = view.title();
        let narrow = self.slim();
        let base = map::spot(div().id(id), id, name).role(Role::Tab).aria_label(name).aria_selected(on).group("tab").tab_index(0)
            .relative().flex_none().w(em(wide)).h_full().pt(em(LIP)).cursor_pointer()
            .on_click(cx.listener(move |this, _, w, cx| this.open_tab(view, w, cx)))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| this.rest_on(view, left, *over, cx)));
        // The top of the own vault takes what is dropped on its tab.
        let base = if view == View::Files && self.shared.is_none() && self.phase == Phase::Open {
            self.takes(base, text(&self.vault, "root"), t, cx)
        } else {
            base
        };
        let lamp = div().size(em(8.)).flex_none().rounded_full().map(|d| if on {
            d.bg(gpui::white()).shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), theme::white(0.6)).blur_radius(px(7.))])
        } else {
            d.bg(t.seam).shadow(vec![gpui::BoxShadow::new(px(0.), px(1.), theme::white(0.1))]).group_hover("tab", |s| s.bg(gpui::rgb(0xb4b4b4)))
        });
        base
            .when(on, |d| d.child(open_tab(t)))
            // Set off from the strip by as much on every side.
            .child(div().id("hover").absolute().top(em(LIP + 6.)).bottom(em(6.)).left(em(6.)).right(em(6.)).rounded(em(6.)).map(|d| if on { d } else {
                d.group_hover("tab", |s| s.bg(gpui::rgb(0x5e5e5e))).group_active("tab", |s| s.bg(gpui::rgb(0x424242)))
            }))
            .child(div().relative().size_full().flex().items_center().when(narrow, |d| d.justify_center()).gap(em(if narrow { 6. } else { 8. }))
                .child(if narrow { icon(sign, if on { t.text } else { t.mark }).into_any_element() } else { lamp.into_any_element() })
                .child(div().when(!narrow, |d| d.flex_1()).when(narrow, |d| d.text_size(em(12.))).whitespace_nowrap().when(on, |d| d.font_weight(FontWeight::SEMIBOLD)).child(name)
                    ).when(!narrow, |d| d.px(em(16.))))
            .focus_visible(move |s| s.rounded(em(6.)).shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), t.text).spread_radius(px(2.)).inset()]))
            .into_any_element()
    }

    /// The fifth place of a narrow window: what has no tab.
    fn more_tab(&self, t: Theme, on: bool, cx: &mut Context<Self>) -> El {
        let asks = !self.needs().is_empty();
        map::spot(div().id("nav-more"), "nav-more", "More").role(Role::Button).aria_label("More").group("tab").tab_index(0).relative().size_full().pt(em(LIP)).cursor_pointer()
            .on_click(cx.listener(|this, c: &gpui::ClickEvent, w, cx| {
                let mut items: Vec<(Act, SharedString)> = this.needs().into_iter().map(|n| (Act::Page(n.2), n.1.into())).collect();
                items.extend([(Act::Page(View::Transfers), this.transfer_words().into()), (Act::Page(View::Storage), "Storage and copies".into()), (Act::Page(View::Settings), "Settings".into()), (Act::Lock, "Lock".into())]);
                this.open_menu(c.position(), items, w, cx)
            }))
            .when(on, |d| d.child(open_tab(t)))
            .child(div().relative().size_full().flex().items_center().justify_center().gap(em(6.)).text_size(em(12.))
                .child(if asks { ui::lamp(t.pending).into_any_element() } else { icon("more", t.mark).into_any_element() }).child("More"))
            .focus_visible(move |s| s.shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), t.text).spread_radius(px(2.)).inset()]))
            .into_any_element()
    }

    pub(super) fn open_tab(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.peek = None;
        if view != View::Files {
            return self.go(view, cx);
        }
        if self.shared.is_some() {
            return self.choose_vault(None, cx);
        }
        // From another place back to the folder that was open, and from a
        // folder to the top.
        let root = text(&self.vault, "root").to_string();
        let to = if self.view == View::Files && self.list.found.is_none() || self.list.folder.is_empty() { root } else { self.list.folder.clone() };
        self.open_folder(&to, window, cx);
    }

    /// What needs the owner and has no other place, the most urgent first.
    pub(super) fn needs(&self) -> Vec<(&'static str, String, View)> {
        let mut out = Vec::new();
        if self.owner() && !self.pairings.is_empty() {
            let n = self.pairings.len();
            out.push(("nav-devices", if n == 1 { "1 device waits".to_string() } else { format!("{n} devices wait") }, View::Devices));
        }
        if let Some(words) = self.kit_words() {
            out.push(("kit", words.to_string(), View::Settings));
        }
        if let Some(part) = storage::filled(&self.coverage).filter(|p| *p >= storage::TIGHT) {
            out.push(("tight", format!("{} % of the space used", (part * 100.).floor()), View::Storage));
        }
        if self.pairings.is_empty() && self.one_owner() {
            out.push(("nav-devices", "Devices, one full access".to_string(), View::Devices));
        }
        out
    }

    fn attention(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let all = self.needs();
        let (id, words, view) = all.first()?.clone();
        let words = SharedString::from(words);
        Some(div().flex().min_w(em(0.))
            .child(ui::frame(t, id, words.clone(), Kind::Quiet, true, cx.listener(move |this, _, _, cx| this.go(view, cx))).min_w(em(30.)).flex_shrink(1.).px(em(8.)).text_size(em(12.)).child(ui::lamp(t.pending))
                // Beside a transfer a small foot has room for the lamp alone.
                .map(|d| if self.width < 860. && !self.is_quiet() { d.tooltip(ui::tip(words.to_string())) } else { d.child(div().min_w(em(0.)).truncate().child(words)) }))
            .when(all.len() > 1, |d| d.child(ui::frame(t, "attention", format!("{} more", all.len() - 1).into(), Kind::Quiet, true, cx.listener(|this, c: &gpui::ClickEvent, w, cx| {
                let items = this.needs().into_iter().map(|n| (Act::Page(n.2), n.1.into())).collect();
                this.open_menu(c.position(), items, w, cx)
            })).px(em(6.)).text_size(em(12.)).child(format!("+{}", all.len() - 1))))
            .into_any_element())
    }

    /// How many letters of the name of a transfer the foot has room for,
    /// beside the tabs and the other keys.
    fn name_letters(&self) -> f32 {
        if self.slim() {
            return 40.;
        }
        let used = 370. + 180. + if self.needs().is_empty() { 0. } else { 170. } + if self.width >= 1000. { 150. } else { 0. } + if self.has_meter() { 96. } else { 0. };
        // The kind of transfer and its share take the rest.
        ((self.width - used - 100.) / 7.).floor().clamp(if self.width < 860. { 10. } else { 18. }, 32.)
    }

    /// Nothing moves, here or on the way from the web.
    fn is_quiet(&self) -> bool {
        self.jobs.iter().all(transfers::is_ended) && self.links.live().is_empty()
    }

    /// The bar beside the used space gives way to a transfer.
    fn has_meter(&self) -> bool {
        self.width >= 1300. || self.width >= 1000. && self.is_quiet()
    }

    /// What moves and how far it is, or how many need the person.
    pub(super) fn transfer_words(&self) -> String {
        let live: Vec<&Value> = self.jobs.iter().filter(|j| !transfers::is_ended(j)).collect();
        let stuck = self.jobs.iter().filter(|j| matches!(text(j, "state"), "blocked" | "failed")).count() + self.links.stuck();
        if stuck > 0 {
            return if stuck == 1 { "1 transfer needs you".into() } else { format!("{stuck} transfers need you") };
        }
        let part = |j: &Value| match (j["size"].as_u64().unwrap_or(0), j["confirmedBytes"].as_u64().unwrap_or(0)) { (0, _) => String::new(), (all, now) => format!(", {}%", now * 100 / all) };
        match (&live[..], &self.links.live()[..]) {
            ([], []) => "Transfers".into(),
            ([], [f]) => {
                let (name, part) = links::Links::one(f);
                format!("The server gets {}, {:.0}%", columns::shorten(&name, self.name_letters(), |s| s.chars().count() as f32), (part * 100.).floor())
            }
            ([j], []) => {
                let verb = match (text(j, "state"), text(j, "direction")) { ("paused", _) => "Paused:", ("waitingForNetwork", _) => "Waiting:", (_, "upload") => "Uploading", _ => "Downloading" };
                // The end of a long name and how far it is always show.
                format!("{verb} {}{}", columns::shorten(text(j, "name"), self.name_letters(), |s| s.chars().count() as f32), part(j))
            }
            (own, links) => format!("{} transfers", own.len() + links.len()),
        }
    }

    fn transfer_status(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let live = self.jobs.iter().filter(|j| !transfers::is_ended(j)).count() + self.links.live().len();
        let stuck = self.jobs.iter().filter(|j| matches!(text(j, "state"), "blocked" | "failed")).count() + self.links.stuck();
        let spoken = if stuck > 0 { format!("Transfers, {stuck} need{} you", if stuck == 1 { "s" } else { "" }) } else if live > 0 { format!("Transfers, {live} active") } else { "Transfers".into() };
        let words = self.transfer_words();
        self.foot_link(t, "nav-transfers", spoken, self.view == View::Transfers, cx.listener(|this, _, _, cx| this.go(View::Transfers, cx))).flex_none().text_size(em(12.))
            .when(stuck > 0, |d| d.child(ui::lamp(t.pending)))
            .child(words).into_any_element()
    }

    fn space_status(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let usage = storage::usage(&self.coverage);
        let words = usage.map_or("Storage".to_string(), |(used, _, all)| format!("{} of {} used", ui::size(used), ui::size(all)));
        self.foot_link(t, "nav-storage", "Storage and copies", false, cx.listener(|this, _, _, cx| this.go(View::Storage, cx))).text_size(em(12.)).child(words)
            .when_some(storage::filled(&self.coverage).filter(|_| self.has_meter()), |d, part| d.child(ui::meter(t, part as f32, (part >= storage::TIGHT).then_some(t.pending)).w(em(88.))))
            .into_any_element()
    }

    /// In a narrow window what moves has a line above the tabs.
    pub(super) fn transfer_line(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        if !self.slim() || !self.foot() || self.view == View::Transfers || self.links.list.is_empty() && self.jobs.iter().all(|j| text(j, "state") != "failed" && transfers::is_ended(j)) {
            return None;
        }
        let words = self.transfer_words();
        let part = match &self.jobs.iter().filter(|j| !transfers::is_ended(j)).collect::<Vec<_>>()[..] {
            [j] if j["size"].as_u64().unwrap_or(0) > 0 => Some(j["confirmedBytes"].as_f64().unwrap_or(0.) as f32 / j["size"].as_f64().unwrap_or(1.) as f32),
            [] if self.links.live().len() == 1 => Some(links::Links::one(self.links.live()[0]).1),
            _ => None,
        };
        Some(ui::frame(t, "nav-transfers", words.clone().into(), Kind::Quiet, true, cx.listener(|this, _, _, cx| this.go(View::Transfers, cx)))
            .w_full().h(em(28.)).rounded(em(0.)).justify_start().bg(t.heading()).text_size(em(12.)).child(div().flex_1().min_w(em(0.)).truncate().child(words))
            .when_some(part, |d, p| d.child(ui::meter(t, p, None).w(em(88.)))).into_any_element())
    }

    // -- a look into a place ----------------------------------------------------------

    /// The pointer came to a tab, or left it.
    fn rest_on(&mut self, view: View, left: f32, over: bool, cx: &mut Context<Self>) {
        self.peek_count += 1;
        let mine = self.peek_count;
        if !over {
            if self.peek.as_ref().is_some_and(|p| p.view == view) {
                self.leave_peek(cx);
            }
            return;
        }
        if self.tab_of() == Some(view) || self.slim() || self.covered() || cx.has_active_drag() {
            self.peek = None;
            return cx.notify();
        }
        // From one tab to the next it goes along at once.
        let shown = self.peek.as_ref().is_some_and(|p| p.shows);
        self.peek = Some(Peek { view, shows: shown, held: false, left, items: Vec::new(), total: None, number: mine });
        cx.spawn(async move |this, cx| {
            if !shown {
                cx.background_executor().timer(REST).await;
            }
            this.update(cx, |this, cx| {
                if let Some(p) = this.peek.as_mut().filter(|p| p.number == mine) {
                    p.shows = true;
                    this.fill_peek(cx);
                    cx.notify();
                }
            }).ok();
        }).detach();
    }

    /// It goes a moment after the pointer left, so that one can get into it.
    fn leave_peek(&mut self, cx: &mut Context<Self>) {
        self.peek_count += 1;
        let mine = self.peek_count;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(160)).await;
            this.update(cx, |this, cx| {
                if this.peek_count == mine && !this.peek.as_ref().is_some_and(|p| p.held) {
                    this.peek = None;
                    cx.notify();
                }
            }).ok();
        }).detach();
    }

    fn fill_peek(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &self.peek else { return };
        let (view, number) = (p.view, p.number);
        let own = self.shared.is_some();
        let request = match view {
            View::Files => Self::view_change("folder", json!({"id": if own { "" } else { text(&self.vault, "root") }})),
            View::Recent => Self::view_change("recent", json!({})),
            View::Trash => Self::view_change("trashList", json!({})),
            _ => {
                let items = self.share_items();
                if let Some(p) = &mut self.peek {
                    (p.total, p.items) = (Some(items.len()), items);
                }
                return;
            }
        };
        // The own vault, also while a shared folder is on screen.
        let ask = if own && view == View::Files { Self::ask_across } else { Self::ask };
        ask(self, request, cx, move |this: &mut Self, r: Reply, cx: &mut Context<Self>| {
            let sort = this.list.sort;
            let Ok(v) = r else { return };
            let mut items = v[if view == View::Trash { "items" } else { "entries" }].as_array().cloned().unwrap_or_default();
            if view == View::Files {
                list::order(&mut items, sort, &this.list.facts);
            }
            if let Some(p) = this.peek.as_mut().filter(|p| p.number == number) {
                p.total = Some(items.len());
                items.truncate(4);
                p.items = items;
                cx.notify();
            }
        });
    }

    pub(super) fn peek_view(&mut self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let p = self.peek.as_ref().filter(|p| p.shows && p.total.is_some())?;
        let (view, items, total) = (p.view, p.items.clone(), p.total.unwrap_or(0));
        let left = p.left.min(self.width - 520. - 12.).max(12.);
        for e in items.iter().filter(|e| view != View::Trash && !e["media"].is_null() && e["path"].is_string()) {
            self.want_picture(e, "thumbnail", cx);
        }
        let count = if view == View::Recent { "The newest".to_string() } else { ui::plural(total, "item") };
        Some(div().absolute().left(em(left)).bottom(em(FOOT - 5.)).pb(em(8.)).w(em(520.)).id("peek-room").occlude().on_hover(cx.listener(|this, over: &bool, _, cx| {
                if let Some(p) = &mut this.peek {
                    p.held = *over;
                }
                if !over { this.leave_peek(cx) }
            }))
            .child(map::spot(div().id("peek"), "peek", format!("A look into {}", view.title())).role(Role::Group).rounded(em(4.)).border_1().border_color(t.edge).bg(t.float()).shadow(theme::floats())
                .child(div().h(em(36.)).px(em(12.)).flex().items_center().child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(view.title())).child(div().text_size(em(12.)).text_color(t.soft).child(count)))
                .child(div().flex().gap(em(8.)).px(em(12.)).pb(em(12.)).map(|d| if items.is_empty() {
                    d.child(div().h(em(76.)).flex().items_center().text_color(t.soft).child("Nothing is here."))
                } else {
                    d.children(items.iter().enumerate().map(|(i, e)| {
                        let name = text(e, "name").to_string();
                        let entry = e.clone();
                        let picture = self.picture_of(e, "thumbnail");
                        map::spot(div().id(("peek", i)), ("peek", i), name.clone()).role(Role::Button).aria_label(name.clone()).cursor_pointer()
                            .w(em((520. - 26. - 24.) / 4.)).rounded(em(4.)).border_1().border_color(t.edge).overflow_hidden().bg(t.panel).hover(move |s| s.bg(t.hover))
                            .child(div().h(em(76.)).bg(t.way).flex().items_center().justify_center().overflow_hidden().child(match picture {
                                Some(p) => upper::thumbnail(t, e, p, (520. - 26. - 24.) / 4. - 2., 76.),
                                None => gpui::svg().path(if text(e, "kind") == "share" { "people" } else { ui::kind_icon(e) }).size(em(28.)).text_color(t.mark).into_any_element(),
                            }))
                            .child(div().h(em(28.)).px(em(12.)).flex().items_center().text_size(em(12.)).border_t_1().border_color(t.edge).child(div().truncate().child(name)))
                            .on_click(cx.listener(move |this, _, w, cx| this.open_peeked(view, &entry, w, cx)))
                    }))
                })))
            .into_any_element())
    }

    fn open_peeked(&mut self, view: View, e: &Value, window: &mut Window, cx: &mut Context<Self>) {
        self.peek = None;
        let id = text(e, "id").to_string();
        match view {
            View::Shared => self.open_share(&id, cx),
            View::Files if self.shared.is_some() => {
                self.choose_vault(None, cx);
                if is_folder(e) { self.open_folder(&id, window, cx) } else { self.list.wanted = Some(id) }
            }
            View::Files if is_folder(e) => self.open_folder(&id, window, cx),
            View::Files => {
                let root = text(&self.vault, "root").to_string();
                self.open_folder(&root, window, cx);
                self.list.show(&id);
            }
            _ => {
                self.go(view, cx);
                self.list.show(&id);
            }
        }
        cx.notify();
    }

    // -- the halves -------------------------------------------------------------------

    pub(super) fn browser(&mut self, t: Theme, window: &mut Window, cx: &mut Context<Self>) -> El {
        if self.slim() {
            return self.one_column(t, window, cx);
        }
        let (high, low) = self.halves();
        let details = self.details_width();
        let upper = self.upper(t, self.width - details - 1., high, window, cx);
        let side = self.details(t, high, cx);
        div().flex_1().min_h(em(0.)).flex().flex_col()
            .child(div().h(em(high)).flex_none().flex().overflow_hidden()
                .child(div().flex_1().min_w(em(0.)).h_full().flex().flex_col().child(upper))
                .child(div().id("details").role(Role::Complementary).aria_label("Details").w(em(details + 1.)).flex_none().h_full().flex().flex_col().bg(t.panel).border_l_1().border_color(t.seam).child(side)))
            .child(self.divider(t, cx))
            .child(div().h(em(low)).flex_none().overflow_hidden().child(self.columns(t, low, window, cx)))
            .into_any_element()
    }

    fn divider(&self, t: Theme, cx: &mut Context<Self>) -> El {
        map::spot(div().id("divider"), "divider", "Height of the columns").role(Role::Splitter).aria_label("Height of the columns").group("divider").tab_index(0)
            .h(em(DIVIDER)).flex_none().w_full().flex().items_center().justify_center().bg(t.bar()).shadow(vec![theme::lit()]).border_t_1().border_b_1().border_color(t.seam).cursor(gpui::CursorStyle::ResizeUpDown)
            .child(div().w(em(32.)).h(em(3.)).rounded(em(1.5)).bg(gpui::rgb(0x484848)).group_hover("divider", |s| s.bg(gpui::rgb(0xe8e8e8))))
            .focus_visible(move |s| s.bg(t.hover).border_color(t.text))
            .on_drag(Divides, |_, _, _, cx| cx.new(|_| Divides))
            .on_click(cx.listener(|this, c: &gpui::ClickEvent, window, cx| if c.click_count() == 2 {
                this.low = None;
                this.keep_later(window, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let by = match e.keystroke.key.as_str() { "up" => 24., "down" => -24., _ => return };
                this.low = Some(this.halves().1 + by);
                this.low = Some(this.halves().1);
                this.keep_later(window, cx);
                cx.stop_propagation();
                cx.notify();
            }))
            .into_any_element()
    }

    /// The divider follows the pointer.
    pub(super) fn follows_divider<D: gpui::InteractiveElement>(&self, d: D, cx: &mut Context<Self>) -> D {
        d.on_drag_move(cx.listener(|this, e: &gpui::DragMoveEvent<Divides>, window, cx| {
            let at = f32::from(e.event.position.y) / this.scale;
            this.low = Some(this.height - FOOT - at - DIVIDER / 2.);
            this.low = Some(this.halves().1);
            this.keep_later(window, cx);
            cx.notify();
        }))
    }

    // -- the list beside the settings ---------------------------------------------------

    /// What the settings lead to: a list at the left, or a row above the
    /// page of a narrow window.
    pub(super) fn beside(&self, t: Theme, page: El, cx: &mut Context<Self>) -> El {
        let mut items = vec![("page-settings", "settings", "Settings", View::Settings), ("nav-devices", "devices", "Devices", View::Devices), ("page-storage", "storage", "Storage and copies", View::Storage)];
        if self.shared.is_some() {
            items.push(("nav-people", "people", "People", View::People));
        }
        items.push(("page-help", "help", "Help", View::Help));
        let narrow = self.slim();
        let note = |view: View| match view {
            View::Devices if !self.pairings.is_empty() => Some(match self.pairings.len() { 1 => "1 waits".to_string(), n => format!("{n} wait") }),
            View::Devices if self.one_owner() => Some("one full access".into()),
            _ => None,
        };
        let list = div().id("pages").role(Role::Navigation).aria_label("Settings").flex_none().bg(t.panel)
            .map(|d| if narrow { d.w_full().h(em(BAR)).px(em(8.)).flex().items_center().gap(em(4.)).overflow_x_scroll().border_b_1().border_color(t.seam) } else { d.w(em(236.)).h_full().flex().flex_col().border_r_1().border_color(t.seam) })
            .when(!narrow, |d| d.child(bar(t).font_weight(FontWeight::SEMIBOLD).child("Settings")))
            .children(items.into_iter().map(|(id, sign, name, view)| {
                let (on, note) = (self.view == view, note(view));
                let spoken = note.as_ref().map_or(name.to_string(), |n| format!("{name}, {n}"));
                let click = cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>| this.go(view, cx));
                if narrow {
                    return ui::frame(t, id, spoken.into(), Kind::Quiet, true, click).px(em(8.)).when(on, |d| d.bg(t.chosen()).font_weight(FontWeight::SEMIBOLD)).child(name).into_any_element();
                }
                nav(t, id, spoken, on).on_click(click).child(icon(sign, if on { t.text } else { t.mark })).child(div().flex_1().min_w(em(0.)).truncate().child(name))
                    .when_some(note, |d, n| d.child(ui::lamp(t.pending)).child(div().text_size(em(12.)).font_weight(FontWeight::NORMAL).child(n))).into_any_element()
            }));
        div().flex_1().min_h(em(0.)).flex().when(narrow, |d| d.flex_col()).child(list).child(page).into_any_element()
    }

    /// What is still to do for the recovery kit.
    pub(super) fn kit_words(&self) -> Option<&'static str> {
        if !self.owner() || self.shared.is_some() {
            return None;
        }
        match text(&self.recovery, "step") {
            "test" => return Some("New kit not opened"),
            "cover" => return Some("New kit not finished"),
            "replaced" => return Some("New kit is void"),
            _ => {}
        }
        match text(&self.vault, "recovery") {
            "recovery-ready" => None,
            "kit-exported" => Some("Recovery kit not tested"),
            _ => Some("No recovery kit"),
        }
    }
}

/// The open tab: it grows out of the panel above it with rounded corners.
fn open_tab(t: Theme) -> El {
    use gpui::{PathBuilder, point};
    div().absolute().top_0().bottom(em(4.)).left(em(-ROUND)).right(em(-ROUND)).child(gpui::canvas(|_, _, _| (), move |b, _, window, _| {
        let k = window.rem_size() / px(ui::BASE);
        let (r, lip) = (px(ROUND * k), px(LIP * k));
        let (x0, x1, y0, y1) = (b.left() + r, b.right() - r, b.top() + lip, b.bottom());
        let shape = |mut p: PathBuilder, down: f32| {
            let d = px(down * k);
            let at = |x, y| point(x, y + d);
            p.move_to(at(b.left(), y0));
            p.arc_to(point(r, r), px(0.), false, true, at(x0, y0 + r));
            p.line_to(at(x0, y1 - r));
            p.arc_to(point(r, r), px(0.), false, false, at(x0 + r, y1));
            p.line_to(at(x1 - r, y1));
            p.arc_to(point(r, r), px(0.), false, false, at(x1, y1 - r));
            p.line_to(at(x1, y0 + r));
            p.arc_to(point(r, r), px(0.), false, true, at(b.right(), y0));
            p.line_to(point(b.right(), b.top() + px(1.)));
            p.line_to(point(b.left(), b.top() + px(1.)));
            p.close();
            p.build().ok()
        };
        for (down, dark) in [(3., 0.08), (2., 0.12), (1., 0.18)] {
            if let Some(p) = shape(PathBuilder::fill(), down) {
                window.paint_path(p, theme::black(dark));
            }
        }
        // Lit below its lower edge only.
        if let Some(p) = shape(PathBuilder::fill(), 1.) {
            window.paint_path(p, gpui::rgb(0x707070));
        }
        if let Some(p) = shape(PathBuilder::fill(), 0.) {
            window.paint_path(p, theme::pour((t.panel, t.hover)));
        }
    }).size_full()).into_any_element()
}
