//! Multiline on-canvas text input for the Linux viewer.
//!
//! The visible text remains the engine's own rendering. This zero-size GPUI
//! input owns the keyboard focus, IME composition, selection and clipboard,
//! while `text_edit` translates its events into the layer's kernel gesture.
use crate::gizmo::text::{TextEvent, TextInput};
use gpui::{prelude::*, *};
use std::{cell::RefCell, ops::Range, rc::Rc, time::Instant};

pub(super) struct CanvasTextInput {
    state: Rc<RefCell<State>>,
    entity: Entity<CanvasText>,
    window: AnyWindowHandle,
}

struct State {
    text: String,
    anchor: usize,
    cursor: usize,
    marked: Option<Range<usize>>,
    caret: Option<(Bounds<Pixels>, Bounds<Pixels>)>,
    input_rect: Option<Bounds<Pixels>>,
    events: Vec<TextEvent>,
    wake: Option<Rc<dyn Fn()>>,
    focused: bool,
    focus_requested: bool,
    active: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    undo_group: Option<(UndoGroup, Instant)>,
    composition: Option<Snapshot>,
}

#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    text: String,
    anchor: usize,
    cursor: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UndoGroup {
    Word,
    Space,
    Delete,
}

pub(super) struct CanvasText {
    focus: FocusHandle,
    state: Rc<RefCell<State>>,
}

impl CanvasTextInput {
    pub fn new(initial: &str, window: &mut Window, cx: &mut App) -> Self {
        let state = Rc::new(RefCell::new(State {
            text: initial.to_owned(),
            anchor: initial.len(),
            cursor: initial.len(),
            marked: None,
            caret: None,
            input_rect: None,
            events: Vec::new(),
            wake: None,
            focused: false,
            focus_requested: false,
            active: true,
            undo: Vec::new(),
            redo: Vec::new(),
            undo_group: None,
            composition: None,
        }));
        let entity = cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            CanvasText {
                focus,
                state: state.clone(),
            }
        });
        Self {
            state,
            entity,
            window: window.window_handle(),
        }
    }

    pub fn view(&self) -> AnyElement {
        self.entity.clone().into_any_element()
    }
}

fn emit_event(state: &RefCell<State>, event: TextEvent) {
    let wake = {
        let mut state = state.borrow_mut();
        state.events.push(event);
        state.wake.clone()
    };
    if let Some(wake) = wake {
        wake();
    }
}

fn selection(state: &State) -> Range<usize> {
    state.anchor.min(state.cursor)..state.anchor.max(state.cursor)
}

fn replace(state: &mut State, range: Range<usize>, text: &str) -> Range<usize> {
    let start = range.start;
    state.text.replace_range(range, text);
    state.cursor = start + text.len();
    state.anchor = state.cursor;
    start..state.cursor
}

fn snapshot(state: &State) -> Snapshot {
    Snapshot {
        text: state.text.clone(),
        anchor: state.anchor,
        cursor: state.cursor,
    }
}

fn restore(state: &mut State, snapshot: Snapshot) {
    state.text = snapshot.text;
    state.anchor = snapshot.anchor;
    state.cursor = snapshot.cursor;
    state.marked = None;
    state.composition = None;
}

fn record_undo_before(state: &mut State, before: Snapshot, group: Option<UndoGroup>) {
    let now = Instant::now();
    let coalesce = group.is_some_and(|group| {
        state.undo_group.is_some_and(|(last, at)| {
            last == group && now.duration_since(at).as_millis() < 900
        })
    });
    if !coalesce {
        state.undo.push(before);
    }
    state.undo_group = group.map(|group| (group, now));
    state.redo.clear();
}

fn record_undo(state: &mut State, group: Option<UndoGroup>) {
    let before = snapshot(state);
    record_undo_before(state, before, group);
}

fn insert_group(text: &str) -> Option<UndoGroup> {
    if text.is_empty() {
        Some(UndoGroup::Delete)
    } else if text.chars().all(char::is_whitespace) {
        Some(UndoGroup::Space)
    } else if text.chars().all(|ch| !ch.is_whitespace()) {
        Some(UndoGroup::Word)
    } else {
        None
    }
}

fn undo(shared: &Rc<RefCell<State>>, redo: bool) -> bool {
    let applied = {
        let mut state = shared.borrow_mut();
        let current = snapshot(&state);
        let target = if redo {
            state.redo.pop()
        } else {
            state.undo.pop()
        };
        if let Some(target) = target {
            if redo {
                state.undo.push(current);
            } else {
                state.redo.push(current);
            }
            restore(&mut state, target);
            state.undo_group = None;
            true
        } else {
            false
        }
    };
    if applied {
        edited(shared);
        selection_changed(shared);
    }
    applied
}

fn snap_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn snap_offsets(state: &mut State) {
    state.anchor = snap_boundary(&state.text, state.anchor);
    state.cursor = snap_boundary(&state.text, state.cursor);
}

fn snap_snapshot(snapshot: &mut Snapshot) {
    snapshot.anchor = snap_boundary(&snapshot.text, snapshot.anchor);
    snapshot.cursor = snap_boundary(&snapshot.text, snapshot.cursor);
}

fn external_replace(state: &mut State, value: &str) {
    state.text = value.to_owned();
    snap_offsets(state);
    state.marked = None;
    state.composition = None;
    for snapshot in &mut state.undo {
        snap_snapshot(snapshot);
    }
    for snapshot in &mut state.redo {
        snap_snapshot(snapshot);
    }
}

fn vertical_key_name(key: &str, shift: bool) -> &'static str {
    match (key, shift) {
        ("up", true) => "shiftUp",
        ("up", false) => "up",
        (_, true) => "shiftDown",
        _ => "down",
    }
}

fn edited(shared: &Rc<RefCell<State>>) {
    let text = shared.borrow().text.clone();
    emit_event(shared, TextEvent::Changed(text));
}

fn selection_changed(shared: &Rc<RefCell<State>>) {
    let state = shared.borrow();
    let range = selection(&state);
    let (start, end) = (
        utf8_to_utf16_offset(&state.text, range.start),
        utf8_to_utf16_offset(&state.text, range.end),
    );
    drop(state);
    emit_event(shared, TextEvent::Selection { start, end });
}

impl CanvasText {
    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        let shared = self.state.clone();
        let mut state = shared.borrow_mut();
        if state.marked.is_some() {
            return;
        }
        let mut emit_selection = false;
        let mut emit_text = false;
        let mut handled = true;
        let selection = selection(&state);
        let before = state.text[..state.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index);
        let after = state.text[state.cursor..]
            .chars()
            .next()
            .map_or(state.cursor, |ch| state.cursor + ch.len_utf8());
        let move_to = |state: &mut State, at: usize, extend: bool| {
            state.cursor = at;
            if !extend {
                state.anchor = state.cursor;
            }
        };
        if modifiers.secondary() && !modifiers.alt {
            match stroke.key.as_str() {
                "a" if !modifiers.shift => {
                    state.anchor = 0;
                    state.cursor = state.text.len();
                    emit_selection = true;
                }
                "c" | "x" if !modifiers.shift => {
                    if !selection.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            state.text[selection.clone()].to_owned(),
                        ));
                        if stroke.key == "x" {
                            record_undo(&mut state, Some(UndoGroup::Delete));
                            replace(&mut state, selection, "");
                            emit_text = true;
                        }
                    }
                }
                "v" if !modifiers.shift => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        record_undo(&mut state, insert_group(&text));
                        replace(&mut state, selection, &text);
                        emit_text = true;
                    }
                }
                "z" if !modifiers.shift => {
                    drop(state);
                    undo(&shared, false);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "z" | "y" if modifiers.shift || stroke.key == "y" => {
                    drop(state);
                    undo(&shared, true);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "b" if !modifiers.shift => {
                    drop(state);
                    emit_event(&shared, TextEvent::Key("bold"));
                    cx.stop_propagation();
                    return;
                }
                "i" if !modifiers.shift => {
                    drop(state);
                    emit_event(&shared, TextEvent::Key("italic"));
                    cx.stop_propagation();
                    return;
                }
                "." | ">" if modifiers.shift => {
                    drop(state);
                    emit_event(
                        &shared,
                        TextEvent::Key(if modifiers.alt { "larger10" } else { "larger" }),
                    );
                    cx.stop_propagation();
                    return;
                }
                "," | "<" if modifiers.shift => {
                    drop(state);
                    emit_event(
                        &shared,
                        TextEvent::Key(if modifiers.alt {
                            "smaller10"
                        } else {
                            "smaller"
                        }),
                    );
                    cx.stop_propagation();
                    return;
                }
                "l" if modifiers.alt => {
                    drop(state);
                    emit_event(&shared, TextEvent::Key("alignLeft"));
                    cx.stop_propagation();
                    return;
                }
                "t" if modifiers.alt => {
                    drop(state);
                    emit_event(&shared, TextEvent::Key("alignCenter"));
                    cx.stop_propagation();
                    return;
                }
                "r" if modifiers.alt => {
                    drop(state);
                    emit_event(&shared, TextEvent::Key("alignRight"));
                    cx.stop_propagation();
                    return;
                }
                "enter" => {
                    drop(state);
                    emit_event(&shared, TextEvent::Key("commit"));
                    cx.stop_propagation();
                    return;
                }
                _ => handled = false,
            }
        } else if !modifiers.secondary() && !modifiers.platform {
            match stroke.key.as_str() {
                "escape" if !modifiers.alt => {
                    drop(state);
                    emit_event(&shared, TextEvent::Key("commit"));
                    cx.stop_propagation();
                    return;
                }
                "left" | "right" | "home" | "end" => {
                    let at = match stroke.key.as_str() {
                        "home" => 0,
                        "end" => state.text.len(),
                        "left" if modifiers.shift || selection.is_empty() => before,
                        "right" if modifiers.shift || selection.is_empty() => after,
                        "left" => selection.start,
                        _ => selection.end,
                    };
                    move_to(&mut state, at, modifiers.shift);
                    emit_selection = true;
                }
                "up" | "down" => {
                    let key = vertical_key_name(stroke.key.as_str(), modifiers.shift);
                    drop(state);
                    emit_event(&shared, TextEvent::Key(key));
                    cx.stop_propagation();
                    return;
                }
                "backspace" | "delete" => {
                    let range = if !selection.is_empty() {
                        selection
                    } else if stroke.key == "backspace" {
                        before..state.cursor
                    } else {
                        state.cursor..after
                    };
                    if !range.is_empty() {
                        record_undo(&mut state, Some(UndoGroup::Delete));
                        replace(&mut state, range, "");
                        emit_text = true;
                    }
                }
                "enter" if !modifiers.alt => {
                    record_undo(&mut state, insert_group("\n"));
                    replace(&mut state, selection, "\n");
                    emit_text = true;
                }
                _ => handled = false,
            }
        } else {
            handled = false;
        }
        drop(state);
        if !handled {
            return;
        }
        if emit_text {
            edited(&shared);
        }
        if emit_text || emit_selection {
            selection_changed(&shared);
        }
        cx.notify();
        cx.stop_propagation();
    }
}

impl EntityInputHandler for CanvasText {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let state = self.state.borrow();
        let bytes = utf16_to_utf8_offset(&state.text, range.start)
            ..utf16_to_utf8_offset(&state.text, range.end);
        *adjusted = Some(
            utf8_to_utf16_offset(&state.text, bytes.start)
                ..utf8_to_utf16_offset(&state.text, bytes.end),
        );
        state.text.get(bytes).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let state = self.state.borrow();
        let range = selection(&state);
        Some(UTF16Selection {
            range: utf8_to_utf16_offset(&state.text, range.start)
                ..utf8_to_utf16_offset(&state.text, range.end),
            reversed: state.cursor < state.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let state = self.state.borrow();
        state.marked.clone().map(|range| {
            utf8_to_utf16_offset(&state.text, range.start)
                ..utf8_to_utf16_offset(&state.text, range.end)
        })
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let accepted = {
            let mut state = self.state.borrow_mut();
            if state.marked.take().is_some() {
                if let Some(before) = state.composition.take() {
                    record_undo_before(&mut state, before, None);
                }
                true
            } else {
                false
            }
        };
        if accepted {
            edited(&self.state);
            selection_changed(&self.state);
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shared = self.state.clone();
        {
            let mut state = shared.borrow_mut();
            let explicit = range.map(|range| {
                utf16_to_utf8_offset(&state.text, range.start)
                    ..utf16_to_utf8_offset(&state.text, range.end)
            });
            let marked = state.marked.take();
            if text.is_empty() && state.composition.is_some() {
                if let Some(before) = state.composition.take() {
                    restore(&mut state, before);
                }
            } else {
                let range = explicit.or(marked).unwrap_or_else(|| selection(&state));
                if let Some(before) = state.composition.take() {
                    record_undo_before(&mut state, before, None);
                } else {
                    record_undo(&mut state, insert_group(text));
                }
                replace(&mut state, range, text);
            }
        }
        edited(&shared);
        selection_changed(&shared);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection_range: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shared = self.state.clone();
        {
            let mut state = shared.borrow_mut();
            if state.composition.is_none() {
                state.composition = Some(snapshot(&state));
            }
            let range = range
                .map(|range| {
                    utf16_to_utf8_offset(&state.text, range.start)
                        ..utf16_to_utf8_offset(&state.text, range.end)
                })
                .or(state.marked.take())
                .unwrap_or_else(|| selection(&state));
            let marked = replace(&mut state, range, text);
            if let Some(selection_range) = selection_range {
                let slice = &state.text[marked.clone()];
                let anchor = marked.start + utf16_to_utf8_offset(slice, selection_range.start);
                let cursor = marked.start + utf16_to_utf8_offset(slice, selection_range.end);
                state.anchor = anchor;
                state.cursor = cursor;
            }
            state.marked = (!marked.is_empty()).then_some(marked);
            if text.is_empty() {
                if let Some(before) = state.composition.take() {
                    restore(&mut state, before);
                }
            }
        }
        edited(&shared);
        selection_changed(&shared);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let state = self.state.borrow();
        state
            .input_rect
            .or_else(|| state.caret.map(|(caret, _)| caret))
            .or(Some(element_bounds))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shared = self.state.clone();
        {
            let mut state = shared.borrow_mut();
            state.anchor = utf16_to_utf8_offset(&state.text, range.start);
            state.cursor = utf16_to_utf8_offset(&state.text, range.end);
        }
        selection_changed(&shared);
        cx.notify();
    }
}

impl Render for CanvasText {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let (blurred, refocus) = {
            let mut state = self.state.borrow_mut();
            let blurred = state.focused && !focused;
            state.focused = focused;
            let refocus = state.active && state.focus_requested && !focused;
            if refocus {
                state.focus_requested = false;
            }
            (blurred, refocus)
        };
        if blurred {
            emit_event(&self.state, TextEvent::Blurred);
        }
        if refocus {
            self.focus.focus(window, cx);
        }
        let focus = self.focus.clone();
        let entity = cx.entity();
        div()
            .absolute()
            .size(px(1.))
            .opacity(0.)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        if focus.is_focused(window) {
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, entity),
                                cx,
                            );
                        }
                    },
                )
                .size_full(),
            )
    }
}

impl TextInput for CanvasTextInput {
    fn value(&self) -> String {
        self.state.borrow().text.clone()
    }

    fn selection(&self) -> (usize, usize) {
        let state = self.state.borrow();
        (
            utf8_to_utf16_offset(&state.text, state.anchor),
            utf8_to_utf16_offset(&state.text, state.cursor),
        )
    }

    fn set_selection(&self, start: usize, end: usize) {
        let changed = {
            let mut state = self.state.borrow_mut();
            let anchor = utf16_to_utf8_offset(&state.text, start);
            let cursor = utf16_to_utf8_offset(&state.text, end);
            let changed = state.anchor != anchor || state.cursor != cursor;
            state.anchor = anchor;
            state.cursor = cursor;
            changed
        };
        if changed {
            selection_changed(&self.state);
        }
    }

    fn replace_value(&self, value: &str) {
        external_replace(&mut self.state.borrow_mut(), value);
    }

    fn composing(&self) -> bool {
        self.state.borrow().marked.is_some()
    }

    fn focused(&self) -> bool {
        let state = self.state.borrow();
        state.active && (state.focused || state.focus_requested)
    }

    fn focus(&self) {
        let mut state = self.state.borrow_mut();
        if state.active {
            state.focus_requested = true;
        }
    }

    fn set_font(&self, _: &str, _: f64) {}

    fn misspelled(&self) -> Vec<(usize, usize)> {
        Vec::new()
    }

    fn context_menu(&self, _: (usize, usize)) {}

    fn place(&self, _: Bounds<Pixels>, _: Bounds<Pixels>) {}

    fn stage_caret(&self, caret: Option<(Bounds<Pixels>, Bounds<Pixels>)>) {
        self.state.borrow_mut().caret = caret;
    }

    fn stage_input_rect(&self, rect: Option<Bounds<Pixels>>) {
        self.state.borrow_mut().input_rect = rect;
    }

    fn marked_range(&self) -> Option<(usize, usize)> {
        let state = self.state.borrow();
        state.marked.clone().map(|range| {
            (
                utf8_to_utf16_offset(&state.text, range.start),
                utf8_to_utf16_offset(&state.text, range.end),
            )
        })
    }

    fn take_events(&self) -> Vec<TextEvent> {
        std::mem::take(&mut self.state.borrow_mut().events)
    }

    fn on_event(&self, wake: Rc<dyn Fn()>) {
        self.state.borrow_mut().wake = Some(wake);
    }

    fn take_pending(&self) {}

    fn release_focus(&self, cx: &mut App) {
        {
            let mut state = self.state.borrow_mut();
            state.active = false;
            state.focus_requested = false;
            state.focused = false;
        }
        let focus = self.entity.read(cx).focus.clone();
        let window = self.window;
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                if focus.is_focused(window) {
                    window.blur(cx);
                }
            });
        });
    }

    fn element(&self) -> Option<AnyElement> {
        self.state.borrow().active.then(|| self.view())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Snapshot, State, external_replace, insert_group, record_undo, replace, selection, undo,
        vertical_key_name,
    };
    use gpui::{utf8_to_utf16_offset, utf16_to_utf8_offset};
    use std::{cell::RefCell, rc::Rc};

    fn state(text: &str) -> State {
        State {
            text: text.to_owned(),
            anchor: text.len(),
            cursor: text.len(),
            marked: None,
            caret: None,
            input_rect: None,
            events: Vec::new(),
            wake: None,
            focused: false,
            focus_requested: false,
            active: true,
            undo: Vec::new(),
            redo: Vec::new(),
            undo_group: None,
            composition: None,
        }
    }

    #[test]
    fn utf16_ranges_convert_across_emoji_and_cjk() {
        let text = "héllo 😀 世界";
        for (utf8, utf16) in [
            (0, 0),
            (1, 1),
            (3, 2),
            (4, 3),
            (5, 4),
            (6, 5),
            (7, 6),
            (11, 8),
            (12, 9),
            (15, 10),
            (18, 11),
        ] {
            assert_eq!(utf8_to_utf16_offset(text, utf8), utf16);
            assert_eq!(utf16_to_utf8_offset(text, utf16), utf8);
        }
        assert_eq!(utf16_to_utf8_offset(text, 7), 11);
        assert_eq!(utf8_to_utf16_offset(text, 9), 8);
        assert_eq!(utf16_to_utf8_offset(text, usize::MAX), text.len());
        assert_eq!(utf8_to_utf16_offset(text, usize::MAX), 11);
    }

    #[test]
    fn typing_undo_groups_words_and_redo_restores_them() {
        let shared = Rc::new(RefCell::new(state("")));
        {
            let mut state = shared.borrow_mut();
            for text in ["h", "i", " ", "x"] {
                record_undo(&mut state, insert_group(text));
                let range = selection(&state);
                replace(&mut state, range, text);
            }
            assert_eq!(state.undo.len(), 3);
        }
        assert_eq!(shared.borrow().text, "hi x");
        assert!(undo(&shared, false));
        assert_eq!(shared.borrow().text, "hi ");
        assert!(undo(&shared, false));
        assert_eq!(shared.borrow().text, "hi");
        assert!(undo(&shared, false));
        assert_eq!(shared.borrow().text, "");
        assert!(!undo(&shared, false));
        assert!(undo(&shared, true));
        assert_eq!(shared.borrow().text, "hi");
        assert!(undo(&shared, true));
        assert_eq!(shared.borrow().text, "hi ");
        assert!(undo(&shared, true));
        assert_eq!(shared.borrow().text, "hi x");
        assert!(!undo(&shared, true));
    }

    #[test]
    fn vertical_key_names_match_gpui_shift_names() {
        assert_eq!(vertical_key_name("up", false), "up");
        assert_eq!(vertical_key_name("up", true), "shiftUp");
        assert_eq!(vertical_key_name("down", false), "down");
        assert_eq!(vertical_key_name("down", true), "shiftDown");
    }

    #[test]
    fn external_replacement_snaps_all_stored_offsets() {
        let mut state = state("😀");
        state.anchor = 1;
        state.cursor = 3;
        state.undo.push(Snapshot {
            text: "😀".to_owned(),
            anchor: 2,
            cursor: 4,
        });
        state.redo.push(Snapshot {
            text: "😀".to_owned(),
            anchor: 3,
            cursor: 4,
        });
        state.composition = Some(Snapshot {
            text: "😀".to_owned(),
            anchor: 1,
            cursor: 4,
        });
        external_replace(&mut state, "ab");
        assert_eq!((state.anchor, state.cursor), (1, 2));
        assert_eq!(state.marked, None);
        assert_eq!(state.composition, None);
        assert!(state.undo.iter().chain(state.redo.iter()).all(|snapshot| {
            snapshot.text.is_char_boundary(snapshot.anchor)
                && snapshot.text.is_char_boundary(snapshot.cursor)
        }));
    }
}
