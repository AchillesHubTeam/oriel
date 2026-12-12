//! Text buffer for GPUI fields: selection, IME marked text, undo, UTF-16 mapping.
//! Adapted from the cef-rs-gpui example (MIT, GrenAnHao).

use std::{
    ops::Range,
    sync::OnceLock,
    time::Instant,
};

use cef_rs_gpui::contracts::truncate_utf8_bytes;

pub const MAX_TEXT_BUFFER_BYTES: usize = 16 * 1024;
const MAX_TEXT_UNDO_HISTORY: usize = 32;

pub fn now_monotonic_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let start = EPOCH.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

pub struct TextBuffer {
    pub text: String,
    pub selected_range: Range<usize>,
    pub selection_reversed: bool,
    pub marked_range: Option<Range<usize>>,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub last_interaction_ms: u64,
    undo_stack: Vec<(String, Range<usize>)>,
}

impl TextBuffer {
    pub fn new(text: impl Into<String>) -> Self {
        let raw = text.into();
        let initial = truncate_utf8_bytes(&raw, MAX_TEXT_BUFFER_BYTES);
        let len = initial.len();
        Self {
            text: initial,
            selected_range: len..len,
            selection_reversed: false,
            marked_range: None,
            scroll_x: 0.0,
            scroll_y: 0.0,
            last_interaction_ms: now_monotonic_ms(),
            undo_stack: Vec::new(),
        }
    }

    pub fn touch(&mut self) {
        self.last_interaction_ms = now_monotonic_ms();
    }

    fn clamp_char_boundary(&self, offset: usize) -> usize {
        let mut idx = offset.min(self.text.len());
        while idx > 0 && !self.text.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn sanitize_range(&self, range: Range<usize>) -> Range<usize> {
        let a = self.clamp_char_boundary(range.start);
        let b = self.clamp_char_boundary(range.end);
        a.min(b)..a.max(b)
    }

    pub fn cursor_offset(&self) -> usize {
        let raw = if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        };
        self.clamp_char_boundary(raw)
    }

    pub fn anchor_offset(&self) -> usize {
        let raw = if self.selection_reversed {
            self.selected_range.end
        } else {
            self.selected_range.start
        };
        self.clamp_char_boundary(raw)
    }

    pub fn selected_text(&self) -> &str {
        let range = self.sanitize_range(self.selected_range.clone());
        &self.text[range]
    }

    #[cfg(test)]
    pub fn is_selected_all(&self) -> bool {
        !self.text.is_empty() && self.selected_range == (0..self.text.len())
    }

    pub fn focus_select_all(&mut self) {
        self.selected_range = 0..self.text.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.touch();
    }

    #[cfg(test)]
    pub fn collapse_to_end(&mut self) {
        let len = self.text.len();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.touch();
    }

    pub fn set_from_external(&mut self, next: &str) {
        self.text.clear();
        self.text
            .push_str(&truncate_utf8_bytes(next, MAX_TEXT_BUFFER_BYTES));
        let len = self.text.len();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        self.undo_stack.clear();
    }

    pub fn move_to(&mut self, offset: usize) {
        let clamped = self.clamp_char_boundary(offset);
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        self.touch();
    }

    pub fn select_to(&mut self, offset: usize) {
        let anchor = self.anchor_offset();
        let active = self.clamp_char_boundary(offset);
        if active < anchor {
            self.selected_range = active..anchor;
            self.selection_reversed = true;
        } else {
            self.selected_range = anchor..active;
            self.selection_reversed = false;
        }
        self.touch();
    }

    pub fn prev_char_boundary(&self, offset: usize) -> usize {
        let cur = self.clamp_char_boundary(offset);
        self.text[..cur]
            .char_indices()
            .next_back()
            .map_or(0, |(idx, _)| idx)
    }

    pub fn next_char_boundary(&self, offset: usize) -> usize {
        let cur = self.clamp_char_boundary(offset);
        self.text[cur..]
            .chars()
            .next()
            .map_or(self.text.len(), |ch| cur + ch.len_utf8())
    }

    pub fn line_start_boundary(&self, offset: usize) -> usize {
        let cur = self.clamp_char_boundary(offset);
        self.text[..cur].rfind('\n').map_or(0, |idx| idx + 1)
    }

    pub fn line_end_boundary(&self, offset: usize) -> usize {
        let cur = self.clamp_char_boundary(offset);
        self.text[cur..]
            .find('\n')
            .map_or(self.text.len(), |rel| cur + rel)
    }

    pub fn prev_word_boundary(&self, offset: usize) -> usize {
        let cur = self.clamp_char_boundary(offset);
        if cur == 0 {
            return 0;
        }
        let mut iter = self.text[..cur].char_indices().rev().peekable();
        if let Some(&(_, '\n')) = iter.peek() {
            return cur - 1;
        }
        while let Some(&(_, ch)) = iter.peek() {
            if ch == '\n' || !ch.is_whitespace() {
                break;
            }
            iter.next();
        }
        let Some((idx, first)) = iter.next() else {
            return self.line_start_boundary(cur);
        };
        if first == '\n' {
            return idx + 1;
        }
        let target_class = classify_word_char(first);
        let mut start = idx;
        for (i, ch) in iter {
            if ch == '\n' || classify_word_char(ch) != target_class {
                break;
            }
            start = i;
        }
        start
    }

    pub fn next_word_boundary(&self, offset: usize) -> usize {
        let cur = self.clamp_char_boundary(offset);
        if cur >= self.text.len() {
            return self.text.len();
        }
        let mut iter = self.text[cur..].char_indices().peekable();
        if let Some(&(_, '\n')) = iter.peek() {
            return cur + 1;
        }
        while let Some(&(_, ch)) = iter.peek() {
            if ch == '\n' || !ch.is_whitespace() {
                break;
            }
            iter.next();
        }
        let Some((rel_start, first)) = iter.next() else {
            return self.line_end_boundary(cur);
        };
        if first == '\n' {
            return cur + rel_start;
        }
        let target_class = classify_word_char(first);
        let mut end = cur + rel_start + first.len_utf8();
        for (rel, ch) in iter {
            if ch == '\n' || classify_word_char(ch) != target_class {
                return cur + rel;
            }
            end = cur + rel + ch.len_utf8();
        }
        end
    }

    pub fn select_word_at(&mut self, offset: usize) {
        if self.text.is_empty() {
            self.move_to(0);
            return;
        }
        let line_start = self.line_start_boundary(offset);
        let line_end = self.line_end_boundary(offset);
        let line = &self.text[line_start..line_end];
        if line.is_empty() {
            self.move_to(line_start);
            return;
        }
        let rel = self.clamp_char_boundary(offset).saturating_sub(line_start);
        let probe = if rel < line.len() {
            rel
        } else {
            line.char_indices().next_back().map_or(0, |(i, _)| i)
        };
        let Some(pivot) = line[probe..].chars().next() else {
            self.move_to(line_start);
            return;
        };
        let target_class = classify_word_char(pivot);
        let mut start = probe;
        for (i, ch) in line[..probe].char_indices().rev() {
            if classify_word_char(ch) != target_class {
                break;
            }
            start = i;
        }
        let mut end = probe + pivot.len_utf8();
        for (rel_after, ch) in line[end..].char_indices() {
            if classify_word_char(ch) != target_class {
                end += rel_after;
                self.selected_range = (line_start + start)..(line_start + end);
                self.selection_reversed = false;
                self.marked_range = None;
                self.touch();
                return;
            }
        }
        self.selected_range = (line_start + start)..line_end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.touch();
    }

    pub fn select_line_at(&mut self, offset: usize, multiline: bool) {
        if !multiline {
            self.focus_select_all();
            return;
        }
        let start = self.line_start_boundary(offset);
        let end = self.line_end_boundary(offset);
        self.selected_range = start..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.touch();
    }

    fn push_undo(&mut self) {
        if let Some((last_text, last_sel)) = self.undo_stack.last()
            && *last_text == self.text
            && *last_sel == self.selected_range
        {
            return;
        }
        if self.undo_stack.len() >= MAX_TEXT_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack
            .push((self.text.clone(), self.selected_range.clone()));
    }

    pub fn undo(&mut self) -> bool {
        let Some((prev_text, prev_sel)) = self.undo_stack.pop() else {
            return false;
        };
        self.text = prev_text;
        self.selected_range = self.sanitize_range(prev_sel);
        self.selection_reversed = false;
        self.marked_range = None;
        self.touch();
        true
    }

    fn filter_incoming_text(incoming: &str, multiline: bool) -> String {
        let mut out = String::with_capacity(incoming.len());
        let mut chars = incoming.chars().peekable();
        while let Some(ch) = chars.next() {
            if multiline {
                if ch == '\r' {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    out.push('\n');
                } else if ch == '\t' {
                    out.push_str("  ");
                } else if ch == '\n' || !ch.is_control() {
                    out.push(ch);
                }
            } else if ch == '\r' {
                continue;
            } else if ch == '\n' || ch == '\t' {
                out.push(' ');
            } else if !ch.is_control() {
                out.push(ch);
            }
        }
        out
    }

    fn replace_byte_range(
        &mut self,
        range: Range<usize>,
        incoming: &str,
        multiline: bool,
        record_undo: bool,
    ) {
        let r = self.sanitize_range(range);
        let clean = Self::filter_incoming_text(incoming, multiline);
        let removed_bytes = r.end - r.start;
        let base_len = self.text.len().saturating_sub(removed_bytes);
        let room = MAX_TEXT_BUFFER_BYTES.saturating_sub(base_len);
        let limited = truncate_utf8_bytes(&clean, room);
        if record_undo && (!r.is_empty() || !limited.is_empty()) {
            self.push_undo();
        }
        self.text.replace_range(r.clone(), &limited);
        let next_caret = r.start + limited.len();
        self.selected_range = next_caret..next_caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.touch();
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn insert_str(&mut self, incoming: &str) {
        self.insert_str_filtered(incoming, false);
    }

    pub fn insert_str_filtered(&mut self, incoming: &str, multiline: bool) {
        let target = self
            .marked_range
            .clone()
            .unwrap_or_else(|| self.sanitize_range(self.selected_range.clone()));
        self.replace_byte_range(target, incoming, multiline, true);
    }

    pub fn backspace(&mut self) {
        let sel = self.sanitize_range(self.selected_range.clone());
        let range = if !sel.is_empty() {
            sel
        } else {
            let cur = self.cursor_offset();
            let prev = self.prev_char_boundary(cur);
            prev..cur
        };
        if !range.is_empty() {
            self.replace_byte_range(range, "", false, true);
        } else {
            self.touch();
        }
    }

    pub fn delete_forward(&mut self) {
        let sel = self.sanitize_range(self.selected_range.clone());
        let range = if !sel.is_empty() {
            sel
        } else {
            let cur = self.cursor_offset();
            let next = self.next_char_boundary(cur);
            cur..next
        };
        if !range.is_empty() {
            self.replace_byte_range(range, "", false, true);
        } else {
            self.touch();
        }
    }

    pub fn delete_word_backward(&mut self) {
        let sel = self.sanitize_range(self.selected_range.clone());
        let range = if !sel.is_empty() {
            sel
        } else {
            let cur = self.cursor_offset();
            let prev = self.prev_word_boundary(cur);
            prev..cur
        };
        if !range.is_empty() {
            self.replace_byte_range(range, "", false, true);
        } else {
            self.touch();
        }
    }

    pub fn delete_word_forward(&mut self) {
        let sel = self.sanitize_range(self.selected_range.clone());
        let range = if !sel.is_empty() {
            sel
        } else {
            let cur = self.cursor_offset();
            let next = self.next_word_boundary(cur);
            cur..next
        };
        if !range.is_empty() {
            self.replace_byte_range(range, "", false, true);
        } else {
            self.touch();
        }
    }

    pub fn text_len_utf16(&self) -> usize {
        self.text.encode_utf16().count()
    }

    pub fn offset_to_utf16(&self, utf8_offset: usize) -> usize {
        let clamped = self.clamp_char_boundary(utf8_offset);
        self.text[..clamped].encode_utf16().count()
    }

    pub fn offset_from_utf16(&self, utf16_offset: usize) -> usize {
        let mut utf8 = 0usize;
        let mut utf16 = 0usize;
        for ch in self.text.chars() {
            if utf16 >= utf16_offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    pub fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    pub fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        let a = self.offset_from_utf16(range_utf16.start);
        let b = self.offset_from_utf16(range_utf16.end);
        a.min(b)..a.max(b)
    }

    pub fn unmark(&mut self) {
        self.marked_range = None;
        self.touch();
    }

    pub fn replace_in_utf16_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        multiline: bool,
    ) {
        let target = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.sanitize_range(self.selected_range.clone()));
        self.replace_byte_range(target, new_text, multiline, true);
    }

    pub fn replace_and_mark_in_utf16_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_utf16: Option<Range<usize>>,
        multiline: bool,
    ) {
        let target = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.sanitize_range(self.selected_range.clone()));
        let r = self.sanitize_range(target);
        let clean = Self::filter_incoming_text(new_text, multiline);
        let removed_bytes = r.end - r.start;
        let base_len = self.text.len().saturating_sub(removed_bytes);
        let room = MAX_TEXT_BUFFER_BYTES.saturating_sub(base_len);
        let limited = truncate_utf8_bytes(&clean, room);
        if self.marked_range.is_none() && (!r.is_empty() || !limited.is_empty()) {
            self.push_undo();
        }
        let insertion_start_utf16 = self.offset_to_utf16(r.start);
        self.text.replace_range(r.clone(), &limited);
        let marked_end = r.start + limited.len();
        self.marked_range = if !limited.is_empty() {
            Some(r.start..marked_end)
        } else {
            None
        };
        let inserted_len_utf16 = limited.encode_utf16().count();
        self.selected_range = match new_selected_utf16 {
            Some(sel) => {
                let lo = sel.start.min(sel.end).min(inserted_len_utf16);
                let hi = sel.start.max(sel.end).min(inserted_len_utf16);
                self.range_from_utf16(&(insertion_start_utf16 + lo..insertion_start_utf16 + hi))
            }
            None => marked_end..marked_end,
        };
        self.selection_reversed = false;
        self.touch();
    }

    pub fn wipe_secret(&mut self) {
        let mut bytes = std::mem::take(&mut self.text).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
        drop(bytes);
        for (old, _) in self.undo_stack.drain(..) {
            let mut old_bytes = old.into_bytes();
            old_bytes.fill(0);
            std::hint::black_box(&old_bytes);
        }
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        self.touch();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Punct,
}

fn classify_word_char(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}
