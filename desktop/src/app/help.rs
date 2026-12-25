//! What the marks mean, and the keys.

use super::*;

const MARKS: [(&str, &str); 6] = [
    ("Stored", "The service holds every part of the file."),
    ("Catalog committed", "The signed history of the vault lists this version."),
    ("Independently recoverable", "This computer read it back without the service."),
    ("Verified", "This computer read every byte back and found it as it was stored."),
    ("Backed up", "This computer checked a second copy at another place."),
    ("Preview ready", "An encrypted preview exists. It says nothing about integrity."),
];

impl Drive {
    pub(super) fn help_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let mark = |i: usize, name: &'static str, words: &'static str, m: Mark| {
            line(t).child(ui::glyph(t, i, m, true, 14.)).child(two(t, name.into(), words.into())).into_any_element()
        };
        let mut body: Vec<El> = vec![
            section("The marks of a file").pt(em(0.)).into_any_element(),
            div().text_color(t.dim).child("Six small marks say what is known about each file, always in this order.").into_any_element(),
        ];
        body.extend(MARKS.iter().enumerate().map(|(i, (name, words))| mark(i, name, words, Mark::Filled)));
        body.extend([
            section("How a mark looks").into_any_element(),
            mark(0, "Filled", "It is so.", Mark::Filled),
            mark(0, "Hollow", "It is not so, or not known.", Mark::Hollow),
            mark(0, "Outlined in amber", "It is on its way.", Mark::Pending),
            mark(0, "Filled in light red", "A check failed. The details of the file say why.", Mark::Failed),
            section("Keys").into_any_element(),
            div().flex().flex_col().gap(em(8.)).children(keys::all().into_iter().map(|(key, words)| {
                div().flex().gap(em(12.)).child(div().w(em(150.)).flex_none().text_color(t.dim).child(key)).child(div().flex_1().min_w(em(0.)).child(words))
            })).into_any_element(),
        ]);
        self.page(t, "Help", vec![], body, cx)
    }
}
