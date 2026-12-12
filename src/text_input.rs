use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine,
    SharedString, Style, TextRun, UTF16Selection, Window, actions, div, fill, point, prelude::*,
    px, relative, size,
};

use crate::scrollbar::{FluentScrollState, fluent_scrollbar_overlay};
use crate::theme::FluentTheme;

actions!(
    unir_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Enter,
        Paste,
        Cut,
        Copy,
    ]
);

pub fn bind_text_input_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("TextInput")),
        KeyBinding::new("delete", Delete, Some("TextInput")),
        KeyBinding::new("left", Left, Some("TextInput")),
        KeyBinding::new("right", Right, Some("TextInput")),
        KeyBinding::new("up", Up, Some("TextInput")),
        KeyBinding::new("down", Down, Some("TextInput")),
        KeyBinding::new("shift-left", SelectLeft, Some("TextInput")),
        KeyBinding::new("shift-right", SelectRight, Some("TextInput")),
        KeyBinding::new("ctrl-a", SelectAll, Some("TextInput")),
        KeyBinding::new("ctrl-v", Paste, Some("TextInput")),
        KeyBinding::new("ctrl-c", Copy, Some("TextInput")),
        KeyBinding::new("ctrl-x", Cut, Some("TextInput")),
        KeyBinding::new("home", Home, Some("TextInput")),
        KeyBinding::new("end", End, Some("TextInput")),
        KeyBinding::new("enter", Enter, Some("TextInput")),
    ]);
}

struct LineLayout {
    range: Range<usize>,
    shaped: ShapedLine,
}

pub struct TextInput {
    id: SharedString,
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    multiline: bool,
    monospace: bool,
    height: Option<f32>,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_lines: Vec<LineLayout>,
    last_bounds: Option<Bounds<Pixels>>,
    last_line_height: Pixels,
    is_selecting: bool,
    scroll_state: FluentScrollState,
}

impl TextInput {
    pub fn new(
        id: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id: id.into(),
            focus_handle: cx.focus_handle(),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            multiline: false,
            monospace: false,
            height: None,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: Vec::new(),
            last_bounds: None,
            last_line_height: px(20.0),
            is_selecting: false,
            scroll_state: FluentScrollState::new(),
        }
    }

    pub fn new_multiline(
        id: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            multiline: true,
            height: Some(height),
            ..Self::new(id, placeholder, cx)
        }
    }

    pub fn with_monospace(mut self) -> Self {
        self.monospace = true;
        self
    }

    pub fn text(&self) -> String {
        self.content.to_string()
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        let s = text.into().replace("\r\n", "\n");
        let len = s.len();
        self.content = s.into();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_state.handle.set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    fn ensure_cursor_visible(&self) {
        let Some(visible_h) = self.height else {
            return;
        };
        let ranges = line_ranges(&self.content);
        let cur_line = find_line_for_offset(&ranges, self.cursor_offset());
        let lh = f32::from(self.last_line_height).max(20.0);
        let pad_top = 6.0f32;
        let inner_visible = (visible_h - 12.0).max(lh);
        let cursor_top = pad_top + (cur_line as f32) * lh;
        let cursor_bottom = cursor_top + lh;

        let cur_offset = self.scroll_state.handle.offset();
        let scroll_y = (-f32::from(cur_offset.y)).max(0.0);

        let new_scroll_y = if cursor_top < scroll_y + pad_top {
            (cursor_top - pad_top).max(0.0)
        } else if cursor_bottom > scroll_y + inner_visible {
            (cursor_bottom - inner_visible).max(0.0)
        } else {
            return;
        };

        self.scroll_state
            .handle
            .set_offset(point(cur_offset.x, px(-new_scroll_y)));
    }

    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let clean = if self.multiline {
            text.replace("\r\n", "\n")
        } else {
            text.replace("\r\n", " ").replace('\n', " ")
        };
        let range = self.selected_range.clone();
        let start = range.start.min(self.content.len());
        let end = range.end.min(self.content.len());
        let updated = format!("{}{}{}", &self.content[..start], clean, &self.content[end..]);
        let new_cursor = start + clean.len();
        self.content = updated.into();
        self.selected_range = new_cursor..new_cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        cx.notify();
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            return;
        }
        let offset = self.cursor_offset();
        let ranges = line_ranges(&self.content);
        let cur_line = find_line_for_offset(&ranges, offset);
        if cur_line == 0 {
            self.move_to(0, cx);
            return;
        }
        let col_chars = self.content[ranges[cur_line].start..offset].chars().count();
        let prev = &ranges[cur_line - 1];
        let target = advance_chars(&self.content[prev.clone()], col_chars) + prev.start;
        self.move_to(target, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            return;
        }
        let offset = self.cursor_offset();
        let ranges = line_ranges(&self.content);
        let cur_line = find_line_for_offset(&ranges, offset);
        if cur_line + 1 >= ranges.len() {
            self.move_to(self.content.len(), cx);
            return;
        }
        let col_chars = self.content[ranges[cur_line].start..offset].chars().count();
        let next = &ranges[cur_line + 1];
        let target = advance_chars(&self.content[next.clone()], col_chars) + next.start;
        self.move_to(target, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            let ranges = line_ranges(&self.content);
            let cur_line = find_line_for_offset(&ranges, self.cursor_offset());
            self.move_to(ranges[cur_line].start, cx);
        } else {
            self.move_to(0, cx);
        }
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            let ranges = line_ranges(&self.content);
            let cur_line = find_line_for_offset(&ranges, self.cursor_offset());
            self.move_to(ranges[cur_line].end, cx);
        } else {
            self.move_to(self.content.len(), cx);
        }
    }

    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        }
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        self.is_selecting = true;

        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let clean = if self.multiline {
                text.replace("\r\n", "\n")
            } else {
                text.replace("\r\n", " ").replace('\n', " ")
            };
            self.replace_text_in_range(None, &clean, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.ensure_cursor_visible();
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() || self.last_lines.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds.as_ref() else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        let lh = f32::from(self.last_line_height).max(1.0);
        let rel_y = f32::from(position.y - bounds.top()).max(0.0);
        let line_idx = ((rel_y / lh) as usize).min(self.last_lines.len() - 1);
        let line = &self.last_lines[line_idx];
        let local_idx = line.shaped.closest_index_for_x(position.x - bounds.left());
        (line.range.start + local_idx).min(line.range.end)
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify();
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

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .char_indices()
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .char_indices()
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

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clean = if self.multiline {
            new_text.replace("\r\n", "\n")
        } else {
            new_text.replace("\r\n", " ").replace('\n', " ")
        };

        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        let start = range.start.min(self.content.len());
        let end = range.end.min(self.content.len());

        self.content =
            (self.content[0..start].to_owned() + &clean + &self.content[end..]).into();
        self.selected_range = start + clean.len()..start + clean.len();
        self.marked_range.take();
        self.ensure_cursor_visible();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        let start = range.start.min(self.content.len());
        let end = range.end.min(self.content.len());

        self.content =
            (self.content[0..start].to_owned() + new_text + &self.content[end..]).into();
        if !new_text.is_empty() {
            self.marked_range = Some(start..start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .map(|new_range| new_range.start + start..new_range.end + end)
            .unwrap_or_else(|| start + new_text.len()..start + new_text.len());

        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let lh = self.last_line_height;
        for (idx, line) in self.last_lines.iter().enumerate() {
            if range.start >= line.range.start && range.start <= line.range.end {
                let local_start = range.start - line.range.start;
                let local_end = range.end.min(line.range.end) - line.range.start;
                let y = bounds.top() + lh * (idx as f32);
                return Some(Bounds::from_corners(
                    point(bounds.left() + line.shaped.x_for_index(local_start), y),
                    point(bounds.left() + line.shaped.x_for_index(local_end), y + lh),
                ));
            }
        }
        None
    }

    fn character_index_for_point(
        &mut self,
        pt: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let idx = self.index_for_mouse_position(pt);
        Some(self.offset_to_utf16(idx))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Vec<LineLayout>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    line_height: Pixels,
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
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
        let input = self.input.read(cx);
        let line_count = if input.multiline {
            line_ranges(&input.content).len().max(1)
        } else {
            1
        };
        let total_height = window.line_height() * (line_count as f32);
        let mut style = Style::default();
        style.flex_shrink = 0.0;
        style.size.width = relative(1.).into();
        style.size.height = total_height.into();
        style.min_size.height = total_height.into();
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
        let theme = FluentTheme::current(window.appearance());
        let input = self.input.read(cx);
        let content = input.content.clone();
        let placeholder = input.placeholder.clone();
        let selected_range = input.selected_range.clone();
        let cursor_offset = input.cursor_offset();
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let lh = window.line_height();

        let mut shaped_lines = Vec::new();

        if content.is_empty() {
            let run = TextRun {
                len: placeholder.len(),
                font: style.font(),
                color: theme.text_tertiary.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window
                .text_system()
                .shape_line(placeholder, font_size, &[run], None);
            shaped_lines.push(LineLayout {
                range: 0..0,
                shaped,
            });
        } else {
            let ranges = line_ranges(&content);
            for r in ranges {
                let slice: SharedString = content[r.clone()].to_string().into();
                let run = TextRun {
                    len: slice.len(),
                    font: style.font(),
                    color: style.color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let runs = if slice.is_empty() {
                    Vec::new()
                } else {
                    vec![run]
                };
                let shaped = window
                    .text_system()
                    .shape_line(slice, font_size, &runs, None);
                shaped_lines.push(LineLayout { range: r, shaped });
            }
        }

        let mut selections = Vec::new();
        let mut cursor = None;

        if selected_range.is_empty() {
            let line_idx = shaped_lines
                .iter()
                .position(|l| cursor_offset >= l.range.start && cursor_offset <= l.range.end)
                .unwrap_or(0);
            let line = &shaped_lines[line_idx];
            let local_cursor = cursor_offset.saturating_sub(line.range.start);
            let x = if content.is_empty() {
                px(0.0)
            } else {
                line.shaped.x_for_index(local_cursor)
            };
            let y = bounds.top() + lh * (line_idx as f32);
            cursor = Some(fill(
                Bounds::new(
                    point(bounds.left() + x, y + px(2.0)),
                    size(px(1.5), (lh - px(4.0)).max(px(12.0))),
                ),
                theme.accent,
            ));
        } else if !content.is_empty() {
            for (idx, line) in shaped_lines.iter().enumerate() {
                let sel_start = selected_range.start.max(line.range.start);
                let sel_end = selected_range.end.min(line.range.end);
                if sel_start < sel_end
                    || (selected_range.start <= line.range.end
                        && selected_range.end > line.range.end)
                {
                    let x0 = line
                        .shaped
                        .x_for_index(sel_start.saturating_sub(line.range.start));
                    let x1 = if sel_start < sel_end {
                        line.shaped
                            .x_for_index(sel_end.saturating_sub(line.range.start))
                    } else {
                        x0 + px(6.0)
                    };
                    let y = bounds.top() + lh * (idx as f32);
                    selections.push(fill(
                        Bounds::from_corners(
                            point(bounds.left() + x0, y),
                            point(bounds.left() + x1, y + lh),
                        ),
                        theme.selection_bg,
                    ));
                }
            }
        }

        PrepaintState {
            lines: shaped_lines,
            cursor,
            selections,
            line_height: lh,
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

        for sel in prepaint.selections.drain(..) {
            window.paint_quad(sel);
        }

        let lh = prepaint.line_height;
        for (idx, line) in prepaint.lines.iter().enumerate() {
            let origin = point(bounds.left(), bounds.top() + lh * (idx as f32));
            let _ = line.shaped.paint(origin, lh, window, cx);
        }

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        let lines = std::mem::take(&mut prepaint.lines);
        self.input.update(cx, |input, _cx| {
            input.last_lines = lines;
            input.last_bounds = Some(bounds);
            input.last_line_height = lh;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = FluentTheme::current(window.appearance());
        let is_focused = self.focus_handle.is_focused(window);

        let mut inner = div()
            .id(self.id.clone())
            .w_full()
            .flex()
            .flex_col()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .when(self.multiline, |el| {
                el.on_action(cx.listener(Self::up))
                    .on_action(cx.listener(Self::down))
                    .on_action(cx.listener(Self::enter))
            })
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .px(px(10.0))
            .py(px(6.0))
            .text_size(px(13.0))
            .line_height(px(20.0))
            .text_color(theme.text_primary)
            .font_family(if self.monospace {
                "Consolas"
            } else {
                "Segoe UI"
            });

        if let Some(h) = self.height {
            inner = inner
                .h(px(h))
                .pr(px(14.0))
                .overflow_y_scroll()
                .track_scroll(&self.scroll_state.handle);
        } else {
            inner = inner.overflow_hidden();
        }

        let scroll_overlay = self
            .height
            .map(|_| fluent_scrollbar_overlay(self.scroll_state.clone()));

        // Authentic Windows 11 TextBox shell: subtle 1px border + bottom accent bar on focus
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .rounded(px(4.0))
            .bg(theme.input_bg)
            .border_1()
            .border_color(theme.control_border)
            .overflow_hidden()
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(
                        inner.child(
                            div()
                                .w_full()
                                .flex_shrink_0()
                                .child(TextElement { input: cx.entity() }),
                        ),
                    )
                    .when_some(scroll_overlay, |el, bar| el.child(bar)),
            )
            .child(
                div()
                    .w_full()
                    .h(if is_focused { px(2.0) } else { px(1.0) })
                    .bg(if is_focused {
                        theme.accent
                    } else {
                        theme.input_bottom_border
                    }),
            )
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn line_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            ranges.push(start..idx);
            start = idx + 1;
        }
    }
    ranges.push(start..text.len());
    ranges
}

fn find_line_for_offset(ranges: &[Range<usize>], offset: usize) -> usize {
    ranges
        .iter()
        .position(|r| offset >= r.start && offset <= r.end)
        .unwrap_or(ranges.len().saturating_sub(1))
}

fn advance_chars(s: &str, count: usize) -> usize {
    s.char_indices()
        .nth(count)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len())
}
