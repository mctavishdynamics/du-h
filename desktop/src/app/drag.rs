//! Items that the pointer carries onto a folder.

use std::rc::Rc;

use super::*;

pub(super) struct Dragged {
    pub ids: Vec<String>,
    /// The folder that holds all of them, if one does.
    pub from: Option<String>,
    label: SharedString,
}

/// What the pointer carries: the name, or how many.
struct Carried(SharedString);

impl Render for Carried {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::of(window.appearance());
        div().pl(px(12.)).pt(px(8.)).child(
            div().max_w(px(260.)).px(px(10.)).py(px(5.)).rounded(px(6.)).border_1().border_color(t.accent).bg(t.surface).shadow_md()
                .font_family("Inter").text_size(px(13.)).text_color(t.text).truncate().child(self.0.clone()),
        )
    }
}

/// How long the pointer rests on a folded folder until it opens.
const REST: Duration = Duration::from_millis(700);

impl Drive {
    /// The whole selection when the row is part of it, or the row alone.
    pub(super) fn dragged(&self, e: &Value) -> Dragged {
        let items = if self.list.selected.contains(text(e, "id")) { self.list.picked() } else { vec![e.clone()] };
        Dragged {
            from: self.list.parent_of(&items),
            ids: items.iter().map(|e| text(e, "id").to_string()).collect(),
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
            Some(x) => x.from.as_deref() != above.last().map(String::as_str) && !x.ids.iter().any(|i| above.contains(i)),
            None => what.is::<ExternalPaths>(),
        })
        .drag_over::<Rc<Dragged>>(move |s, _, _, _| s.bg(t.selected()).border_color(t.accent))
        .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(t.selected()).border_color(t.accent))
        .on_drop(cx.listener(move |this, x: &Rc<Dragged>, _, cx| {
            this.move_to(x.ids.clone(), x.from.clone(), to.clone(), cx);
        }))
        .on_drop(cx.listener(move |this, x: &ExternalPaths, _, cx| this.upload(x.0.to_vec(), into.clone(), cx)))
    }

    /// A folded folder of the tree opens when the pointer rests on it.
    pub(super) fn unfolds(&self, d: gpui::Stateful<gpui::Div>, id: String, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        d.on_drag_move(cx.listener(move |this, e: &gpui::DragMoveEvent<Rc<Dragged>>, _, cx| {
            let here = e.bounds.contains(&e.event.position);
            let was = this.hovered.as_ref().is_some_and(|h| h.0 == id);
            if here == was {
                return;
            }
            if !here {
                this.hovered = None;
                return;
            }
            let at = Instant::now();
            this.hovered = Some((id.clone(), at));
            let id = id.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REST).await;
                this.update(cx, |this, cx| {
                    if cx.has_active_drag() && this.hovered == Some((id.clone(), at)) {
                        this.unfolded.insert(id);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }))
    }
}
