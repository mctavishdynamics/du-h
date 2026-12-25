//! Items that the pointer carries onto a folder.

use std::rc::Rc;

use super::*;

pub(super) struct Dragged {
    pub items: Vec<(String, String)>,
    /// The folder that holds all of them, if one does.
    pub from: Option<String>,
    label: SharedString,
}

/// What the pointer carries: the name, or how many.
struct Carried(SharedString);

impl Render for Carried {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::now();
        div().pl(em(12.)).pt(em(8.)).child(
            div().max_w(em(260.)).px(em(12.)).py(em(4.)).rounded(em(4.)).border_1().border_color(t.edge).bg(t.float()).shadow(theme::floats())
                .font_family("Inter").text_size(em(13.)).text_color(t.text).truncate().child(self.0.clone()),
        )
    }
}

/// How long the pointer rests on a folder until it opens.
const REST: Duration = Duration::from_millis(700);

impl Drive {
    /// The whole selection when the row is part of it, or the row alone.
    pub(super) fn dragged(&self, e: &Value) -> Dragged {
        let items = if self.list.selected.contains(text(e, "id")) { self.list.picked() } else { vec![e.clone()] };
        Dragged {
            from: self.list.parent_of(&items),
            items: items.iter().map(|e| (text(e, "id").to_string(), text(e, "name").to_string())).collect(),
            label: if items.len() == 1 { text(e, "name").to_string() } else { ui::plural(items.len(), "item") }.into(),
        }
    }

    pub(super) fn carries(&self, d: gpui::Stateful<gpui::Div>, e: &Value) -> gpui::Stateful<gpui::Div> {
        let may = self.can_write() && e["saving"] != true && !is_job(e);
        d.when(may, |d| d.on_drag(Rc::new(self.dragged(e)), |what, _, _, cx| {
            let words = what.label.clone();
            cx.new(|_| Carried(words))
        }))
    }

    /// Lets a folder take what is dropped on it: not itself, not what holds
    /// it, and not what is in it already.
    pub(super) fn takes(&self, d: gpui::Stateful<gpui::Div>, id: &str, t: Theme, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        if !self.can_write() {
            return d;
        }
        let mut above: Vec<String> = self.folders.path(id).into_iter().map(|x| x.1).collect();
        above.push(id.to_string());
        let (to, into) = (id.to_string(), id.to_string());
        d.can_drop(move |what, _, _| match what.downcast_ref::<Rc<Dragged>>() {
            Some(x) => x.from.as_deref() != above.last().map(String::as_str) && !x.items.iter().any(|i| above.contains(&i.0)),
            None => what.is::<ExternalPaths>(),
        })
        .drag_over::<Rc<Dragged>>(move |s, _, _, _| ui::ring(s.bg(t.hover), t.text))
        .drag_over::<ExternalPaths>(move |s, _, _, _| ui::ring(s.bg(t.hover), t.text))
        .on_drop(cx.listener(move |this, x: &Rc<Dragged>, _, cx| {
            this.move_to(x.items.clone(), x.from.clone(), to.clone(), cx);
        }))
        .on_drop(cx.listener(move |this, x: &ExternalPaths, _, cx| this.upload(x.0.to_vec(), into.clone(), cx)))
    }

    /// A folder opens when the pointer rests on it with items or files.
    pub(super) fn opens_under(&self, d: gpui::Stateful<gpui::Div>, id: String, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let of = id.clone();
        d.on_drag_move(cx.listener(move |this, e: &gpui::DragMoveEvent<Rc<Dragged>>, w, cx| this.hovers(&id, e.bounds.contains(&e.event.position), w, cx)))
            .on_drag_move(cx.listener(move |this, e: &gpui::DragMoveEvent<ExternalPaths>, w, cx| this.hovers(&of, e.bounds.contains(&e.event.position), w, cx)))
    }

    fn hovers(&mut self, id: &str, here: bool, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.hovered.as_ref().is_some_and(|h| h.0 == id);
        if here == was {
            return;
        }
        if !here {
            self.hovered = None;
            return;
        }
        let (id, at) = (id.to_string(), Instant::now());
        self.hovered = Some((id.clone(), at));
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(REST).await;
            this.update_in(cx, |this, window, cx| {
                if cx.has_active_drag() && this.hovered == Some((id.clone(), at)) && this.list.folder != id {
                    this.open_folder(&id, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}
