//! A one-line text field: selection, clipboard, input methods and, for
//! passphrases, a hidden display. It follows the text input example of the
//! gpui crate (Copyright Zed Industries, Apache License 2.0), changed for
//! this program.

use std::ops::Range;

use crate::ui::em;
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    Role, ShapedLine, SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, actions,
    div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::*;
use zeroize::Zeroizing;

use crate::theme::Theme;

actions!(
    text_input,
    [
        Backspace, Delete, Left, Right, SelectLeft, SelectRight, SelectAll, Home, End, Paste, Cut,
        Copy, Submit, Undo, Redo, WordLeft, WordRight, SelectWordLeft, SelectWordRight, SelectHome, SelectEnd,
        DeleteWordLeft, DeleteWordRight,
    ]
);

pub fn bind(cx: &mut App) {
    let c = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("enter", Submit, c),
        KeyBinding::new("ctrl-z", Undo, c),
        KeyBinding::new("ctrl-shift-z", Redo, c),
        KeyBinding::new("ctrl-y", Redo, c),
        KeyBinding::new("ctrl-left", WordLeft, c),
        KeyBinding::new("ctrl-right", WordRight, c),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, c),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, c),
        KeyBinding::new("shift-home", SelectHome, c),
        KeyBinding::new("shift-end", SelectEnd, c),
        KeyBinding::new("ctrl-backspace", DeleteWordLeft, c),
        KeyBinding::new("ctrl-delete", DeleteWordRight, c),
        KeyBinding::new("shift-insert", Paste, c),
        KeyBinding::new("ctrl-insert", Copy, c),
        KeyBinding::new("shift-delete", Cut, c),
    ]);
    // What the hands know on a Mac, beside the others.
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
        KeyBinding::new("cmd-left", Home, c),
        KeyBinding::new("cmd-right", End, c),
        KeyBinding::new("alt-left", WordLeft, c),
        KeyBinding::new("alt-right", WordRight, c),
        KeyBinding::new("alt-backspace", DeleteWordLeft, c),
    ]);
}

/// What a field tells its owner.
pub enum FieldEvent {
    Changed,
    Submitted,
}

impl EventEmitter<FieldEvent> for TextInput {}

/// The text and the selection before a change.
type State = (String, Range<usize>);

/// What the field said before. Letters typed in a row are one step.
#[derive(Default)]
struct History {
    past: Vec<State>,
    future: Vec<State>,
    /// Where the letter typed last ended.
    typed: Option<usize>,
}

impl History {
    const MOST: usize = 100;

    /// Notes that `new` replaces `range` of the text in `before`.
    fn note(&mut self, before: State, range: &Range<usize>, new: &str) {
        let letter = new.graphemes(true).count() == 1;
        if !(letter && range.is_empty() && self.typed == Some(range.start)) {
            self.past.push(before);
            if self.past.len() > Self::MOST {
                self.past.remove(0);
            }
        }
        self.future.clear();
        self.typed = letter.then_some(range.start + new.len());
    }

    fn step(&mut self, now: State, back: bool) -> Option<State> {
        let (from, to) = if back { (&mut self.past, &mut self.future) } else { (&mut self.future, &mut self.past) };
        let state = from.pop()?;
        to.push(now);
        self.typed = None;
        Some(state)
    }
}

/// How far a line is moved to the left, so that the caret is inside the
/// field and no room stays empty at its end.
fn scrolled(before: Pixels, caret: Pixels, line: Pixels, room: Pixels) -> Pixels {
    let edge = px(2.);
    let most = (line + edge - room).max(px(0.));
    before.min(caret).max(caret + edge - room).min(most).max(px(0.))
}

/// The words of a text and what stands between them. In a file name a dot
/// and an underscore end a word too.
fn pieces(text: &str) -> impl Iterator<Item = Range<usize>> {
    text.split_word_bound_indices().flat_map(|(at, word)| {
        let mut out = Vec::new();
        let mut from = at;
        for (i, c) in word.char_indices().filter(|(_, c)| matches!(c, '.' | '_')) {
            out.extend([from..at + i, at + i..at + i + c.len_utf8()]);
            from = at + i + c.len_utf8();
        }
        out.push(from..at + word.len());
        out.into_iter().filter(|r| !r.is_empty())
    })
}

fn words(text: &str) -> impl Iterator<Item = Range<usize>> {
    pieces(text).filter(|r| text[r.clone()].chars().any(char::is_alphanumeric))
}

/// The start of the word before `at`, and the end of the one after it.
fn word_left(text: &str, at: usize) -> usize {
    words(text).map(|r| r.start).take_while(|i| *i < at).last().unwrap_or(0)
}

fn word_right(text: &str, at: usize) -> usize {
    words(text).map(|r| r.end).find(|i| *i > at).unwrap_or(text.len())
}

/// The word that holds `at`, or what stands between two.
fn word_at(text: &str, at: usize) -> Range<usize> {
    pieces(text).find(|r| r.end > at).or_else(|| pieces(text).last()).unwrap_or(0..0)
}

/// How a field is drawn.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Look {
    /// A sunk well of its own.
    Well,
    /// White, inside the row of a list.
    Paper,
    /// Only the text: what is around it draws the well.
    Bare,
}

pub struct TextInput {
    look: Look,
    label: SharedString,
    hidden: bool,
    /// The person asked to see what is hidden, until they leave the field.
    revealed: bool,
    focus_handle: FocusHandle,
    /// Overwritten when it changes: it may be a passphrase or a name.
    content: Zeroizing<String>,
    history: History,
    /// How far the line is moved to the left.
    scroll: Pixels,
    /// Why what it says cannot be used, until it changes.
    refused: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
}

impl TextInput {
    pub fn new(label: &str, placeholder: &str, hidden: bool, cx: &mut Context<Self>) -> Self {
        Self {
            look: Look::Well,
            label: label.to_string().into(),
            hidden,
            revealed: false,
            focus_handle: cx.focus_handle().tab_stop(true),
            content: Zeroizing::default(),
            history: History::default(),
            scroll: px(0.),
            refused: "".into(),
            placeholder: placeholder.to_string().into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
        }
    }

    /// The same field with another look.
    pub fn looks(mut self, look: Look) -> Self {
        self.look = look;
        self
    }

    pub fn focus_handle_of(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    pub fn text(&self) -> String {
        self.content.to_string()
    }

    /// Replaces the text and selects `select`, or all of it.
    pub fn set(&mut self, text: &str, select: Option<Range<usize>>, cx: &mut Context<Self>) {
        self.content = Zeroizing::new(text.to_string());
        self.history = History::default();
        self.selected_range = select.unwrap_or(0..text.len());
        self.selection_reversed = false;
        self.marked_range = None;
        self.refused = "".into();
        cx.emit(FieldEvent::Changed);
        cx.notify();
    }

    /// Says under the field why its text cannot be used.
    pub fn refuse(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.refused = why.into();
        cx.notify();
    }

    #[cfg(test)]
    pub fn refused(&self) -> &str {
        &self.refused
    }

    /// Leaves nothing of the text, not even for undo.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.last_layout = None;
        self.revealed = false;
        self.history = History::default();
        self.refused = "".into();
        if !self.content.is_empty() {
            self.set("", None, cx);
        }
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        self.travel(true, window, cx);
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        self.travel(false, window, cx);
    }

    fn travel(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let now = (self.content.to_string(), self.selected_range.clone());
        let Some((text, selection)) = self.history.step(now, back) else { return };
        self.content = Zeroizing::new(text);
        self.selected_range = selection;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(FieldEvent::Changed);
        cx.notify();
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        self.revealed = false;
        cx.emit(FieldEvent::Submitted);
        cx.notify();
    }

    /// Whether it shows dots instead of its text.
    fn dots(&self) -> bool {
        self.hidden && !self.revealed
    }

    #[cfg(test)]
    pub fn is_revealed(&self) -> bool {
        self.revealed
    }

    /// Dots tell nothing of the words below them: a move by word goes to an
    /// end of the field.
    fn word_back(&self) -> usize {
        if self.hidden { 0 } else { word_left(&self.content, self.cursor_offset()) }
    }

    fn word_on(&self) -> usize {
        if self.hidden { self.content.len() } else { word_right(&self.content, self.cursor_offset()) }
    }

    fn word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.word_back(), window, cx);
    }

    fn word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.word_on(), window, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.word_back(), window, cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.word_on(), window, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), window, cx);
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.word_back(), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete_word_right(&mut self, _: &DeleteWordRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.word_on(), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    /// The middle button puts what was selected last at the pointer.
    fn on_middle(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.move_to(self.index_for_mouse_position(event.position), window, cx);
        // Only Linux keeps a selection for this button.
        #[cfg(target_os = "linux")]
        if let Some(text) = cx.read_from_primary().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text.replace("\n", " "), window, cx);
        }
    }

    /// What the field shows: the text, or one dot for each character.
    fn shown(&self) -> SharedString {
        if self.dots() {
            "•".repeat(self.content.chars().count()).into()
        } else {
            self.content.to_string().into()
        }
    }

    /// The offset in what is shown for an offset in the text, and back.
    fn to_shown(&self, at: usize) -> usize {
        if self.dots() {
            self.content[..at].chars().count() * "•".len()
        } else {
            at
        }
    }

    fn place_of(&self, at: usize) -> usize {
        if self.dots() {
            let n = at / "•".len();
            self.content
                .char_indices()
                .nth(n)
                .map_or(self.content.len(), |(i, _)| i)
        } else {
            at
        }
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                window.play_system_bell();
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                window.play_system_bell();
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        cx.notify();
        window.request_virtual_keyboard();

        let at = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(at, window, cx);
        } else if event.click_count >= 2 {
            let word = if self.hidden || event.click_count > 2 { 0..self.content.len() } else { word_at(&self.content, at) };
            self.is_selecting = false;
            self.move_to(word.start, window, cx);
            self.select_to(word.end, window, cx);
        } else {
            self.move_to(at, window, cx)
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = false;
        #[cfg(target_os = "linux")]
        if !self.hidden && !self.selected_range.is_empty() {
            cx.write_to_primary(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
        }
    }

    /// The button went up outside: only a selection by this field ends.
    fn on_mouse_up_out(&mut self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.on_mouse_up(e, window, cx);
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text.replace("\n", " "), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.hidden {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.hidden {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }

        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        self.place_of(line.closest_index_for_x(position.x - bounds.left() + self.scroll))
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    /// The text with `new` in place of `range`, made in one piece, so that
    /// no part of it stays behind in memory.
    fn replaced(&self, range: &Range<usize>, new: &str) -> Zeroizing<String> {
        let mut out = Zeroizing::new(String::with_capacity(self.content.len() + new.len()));
        out.push_str(&self.content[..range.start]);
        out.push_str(new);
        out.push_str(&self.content[range.end..]);
        out
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        if !self.hidden {
            self.history.note((self.content.to_string(), self.selected_range.clone()), &range, new_text);
        }
        self.content = self.replaced(&range, new_text);
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        self.refused = "".into();
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(FieldEvent::Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        // The first of a composition is what undo goes back to.
        if !self.hidden && self.marked_range.is_none() {
            self.history.note((self.content.to_string(), self.selected_range.clone()), &range, "");
        }
        self.content = self.replaced(&range, new_text);
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;

        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.shown() {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(
                bounds.left() - self.scroll + last_layout.x_for_index(self.to_shown(range.start)),
                bounds.top(),
            ),
            point(
                bounds.left() - self.scroll + last_layout.x_for_index(self.to_shown(range.end)),
                bounds.bottom(),
            ),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;

        if last_layout.text != self.shown() {
            return None;
        }
        let utf8_index = self.place_of(last_layout.closest_index_for_x(line_point.x + self.scroll));
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    scroll: Pixels,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.shown();
        let selected_range =
            input.to_shown(input.selected_range.start)..input.to_shown(input.selected_range.end);
        let cursor = input.to_shown(input.cursor_offset());
        let marked = input
            .marked_range
            .as_ref()
            .map(|r| input.to_shown(r.start)..input.to_shown(r.end));
        let style = window.text_style();
        let theme = Theme::now();

        let (display_text, text_color) = if content.is_empty() {
            (input.placeholder.clone(), if input.look == Look::Paper { theme.ink.opacity(0.6) } else { theme.soft })
        } else {
            (content, style.color)
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(marked_range) = marked.as_ref() {
            vec![
                TextRun {
                    len: marked_range.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len() - marked_range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let cursor_pos = line.x_for_index(cursor);
        let scroll = if input.content.is_empty() { px(0.) } else { scrolled(input.scroll, cursor_pos, line.width(), bounds.size.width) };
        let left = bounds.left() - scroll;
        let (selection, cursor) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(left + cursor_pos, bounds.top()),
                        size(px(1.5), bounds.bottom() - bounds.top()),
                    ),
                    style.color,
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(
                            left + line.x_for_index(selected_range.start),
                            bounds.top(),
                        ),
                        point(
                            left + line.x_for_index(selected_range.end),
                            bounds.bottom(),
                        ),
                    ),
                    style.color.opacity(0.3),
                )),
                None,
            )
        };
        PrepaintState {
            line: Some(line),
            cursor,
            selection,
            scroll,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let line = prepaint.line.take().unwrap();
        let (selection, caret, scroll) = (prepaint.selection.take(), prepaint.cursor.take(), prepaint.scroll);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            // What is selected in a field without the focus takes no key.
            if let Some(selection) = selection
                && focus_handle.is_focused(window)
            {
                window.paint_quad(selection)
            }
            let origin = point(bounds.left() - scroll, bounds.top());
            line.paint(origin, window.line_height(), gpui::TextAlign::Left, None, window, cx).unwrap();
            if focus_handle.is_focused(window)
                && let Some(caret) = caret
            {
                window.paint_quad(caret);
            }
        });

        let selecting = self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
            input.scroll = scroll;
            input.is_selecting
        });
        // The pointer selects also past the edges of the field.
        if selecting {
            let input = self.input.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                if phase == gpui::DispatchPhase::Bubble {
                    input.update(cx, |input, cx| input.on_mouse_move(e, window, cx));
                }
            });
        }
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::now();
        let focused = self.focus_handle.is_focused(window);
        if self.revealed && !self.focus_handle.contains_focused(window, cx) {
            self.revealed = false;
        }
        let eye = self.hidden.then(|| {
            let (name, words) = if self.revealed { ("eye-off", "Hide the passphrase") } else { ("eye", "Show the passphrase") };
            crate::ui::frame(t, "eye", words.into(), crate::ui::Kind::Quiet, true, cx.listener(|this, _, window, cx| {
                this.revealed = !this.revealed;
                window.focus(&this.focus_handle, cx);
                cx.notify();
            }))
            .tooltip(crate::ui::tip(words)).h(em(20.)).px(em(4.)).mr(em(-6.)).cursor_pointer()
            // The caret stays where it is.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(crate::ui::icon(name, t.mark))
        });
        let caps = self.hidden && focused && window.capslock().on;
        let value: SharedString = if self.hidden { "".into() } else { self.content.to_string().into() };
        crate::map::spot(div().id("field"), "field", self.label.clone())
            .role(Role::TextInput)
            .aria_label(self.label.clone())
            .aria_value(value)
            .aria_description(self.refused.clone())
            .flex()
            .flex_col()
            .gap(em(4.))
            .w_full()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_middle))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .when(self.hidden, |d| d.on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify())))
            .child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .line_height(em(18.))
                    .flex().items_center().gap(em(4.))
                    .map(|d| match self.look {
                        Look::Well => d.h(em(28.)).px(em(9.)).rounded(em(4.)).border_1().border_color(t.edge).bg(t.well).shadow(vec![crate::theme::sunk()])
                            .when(focused, |d| crate::ui::ring(d.bg(gpui::rgb(0x434343)), t.text))
                            .when(!self.refused.is_empty(), |d| if focused { crate::ui::ring(d, t.failure) } else { d.border_color(t.failure) }),
                        Look::Paper => d.h(em(20.)).px(em(4.)).rounded(em(4.)).bg(t.text).text_color(t.ink),
                        Look::Bare => d.h(em(18.)),
                    })
                    .child(div().flex_1().min_w(em(0.)).child(TextElement { input: cx.entity() }))
                    .children(eye),
            )
            .when(caps, |d| d.child(crate::map::spot(div().id("caps"), "caps", "Caps Lock is on").role(Role::Status).aria_label("Caps Lock is on").flex().items_center().gap(em(8.)).child(crate::ui::lamp(t.pending)).child("Caps Lock is on")))
            .when(!self.refused.is_empty(), |d| d.child(div().id("refused").role(Role::Alert).aria_label(self.refused.clone()).flex().items_center().gap(em(8.)).child(crate::ui::lamp(t.failure)).child(div().flex_1().min_w(em(0.)).child(self.refused.clone()))))
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_caret_is_always_inside_the_field() {
        let see = |before: f32, caret: f32| f32::from(scrolled(px(before), px(caret), px(1000.), px(200.)));
        // At the end, then back to the left: the line moves only when the
        // caret would leave the field.
        assert_eq!(see(0., 1000.), 802.);
        assert_eq!(see(802., 900.), 802.);
        assert_eq!(see(802., 700.), 700.);
        assert_eq!(see(700., 0.), 0.);
        // A line that got short again fills the field.
        assert_eq!(f32::from(scrolled(px(802.), px(100.), px(100.), px(200.))), 0.);
    }

    #[test]
    fn words_are_found_from_every_place() {
        let t = "my photo-of  the_sea.jpg";
        let left = |at| &t[..word_left(t, at)];
        assert_eq!(left(t.len()), "my photo-of  the_sea.");
        assert_eq!(left(10), "my photo-");
        assert_eq!(left(9), "my ");
        assert_eq!(left(8), "my ");
        assert_eq!(left(1), "");
        let right = |at| &t[..word_right(t, at)];
        assert_eq!(right(0), "my");
        assert_eq!(right(2), "my photo");
        assert_eq!(right(11), "my photo-of  the");
        assert_eq!(right(t.len()), t);
        // A letter with its accent as a sign of its own is not cut.
        let e = "cafe\u{301} noir";
        assert_eq!(word_right(e, 0), "cafe\u{301}".len());
        assert_eq!(word_left(e, "cafe\u{301}".len()), 0);
        assert_eq!(word_at(t, 4), 3..8);
        assert_eq!(word_at("a b", 3), 2..3);
        assert_eq!(word_at("", 0), 0..0);
    }

    #[test]
    fn undo_goes_back_in_steps_and_redo_returns() {
        let mut h = History::default();
        let mut text = String::from("photo.jpg");
        let put = |h: &mut History, text: &mut String, range: Range<usize>, new: &str| {
            h.note((text.clone(), range.clone()), &range, new);
            text.replace_range(range, new);
        };
        // The stem is selected and typed over, letter by letter.
        put(&mut h, &mut text, 0..5, "b");
        put(&mut h, &mut text, 1..1, "a");
        put(&mut h, &mut text, 2..2, "y");
        assert_eq!(text, "bay.jpg");
        put(&mut h, &mut text, 3..7, "");
        let back = h.step((text, 3..3), true).unwrap();
        assert_eq!(back.0, "bay.jpg");
        let first = h.step(back, true).unwrap();
        assert_eq!(first, ("photo.jpg".into(), 0..5));
        assert!(h.step(first.clone(), true).is_none());
        let again = h.step(first, false).unwrap();
        assert_eq!(again.0, "bay.jpg");
        assert_eq!(h.step(again, false).unwrap().0, "bay");
    }
}
