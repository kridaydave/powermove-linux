//! Multiline on-canvas text input for the Linux viewer.
//!
//! The visible text remains the engine's own rendering. This zero-size GPUI
//! input owns the keyboard focus, IME composition, selection and clipboard,
//! while `text_edit` translates its events into the layer's kernel gesture.
use crate::gizmo::text::{TextEvent, TextInput};
use gpui::{prelude::*, *};
use std::{cell::RefCell, ops::Range, rc::Rc};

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
                            replace(&mut state, selection, "");
                            emit_text = true;
                        }
                    }
                }
                "v" if !modifiers.shift => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        replace(&mut state, selection, &text);
                        emit_text = true;
                    }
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
                    let key = match (stroke.key.as_str(), modifiers.shift) {
                        ("up", true) => "upExtend",
                        ("up", false) => "up",
                        (_, true) => "downExtend",
                        _ => "down",
                    };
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
                        replace(&mut state, range, "");
                        emit_text = true;
                    }
                }
                "enter" if !modifiers.alt => {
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
        if self.state.borrow_mut().marked.take().is_some() {
            edited(&self.state);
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
            let range = range
                .map(|range| {
                    utf16_to_utf8_offset(&state.text, range.start)
                        ..utf16_to_utf8_offset(&state.text, range.end)
                })
                .or(state.marked.take())
                .unwrap_or_else(|| selection(&state));
            state.marked = None;
            replace(&mut state, range, text);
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
        {
            let mut state = self.state.borrow_mut();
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
        }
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
        let mut state = self.state.borrow_mut();
        state.anchor = utf16_to_utf8_offset(&state.text, start);
        state.cursor = utf16_to_utf8_offset(&state.text, end);
    }

    fn replace_value(&self, value: &str) {
        let mut state = self.state.borrow_mut();
        state.text = value.to_owned();
        state.anchor = state.text.len().min(state.anchor);
        state.cursor = state.text.len().min(state.cursor);
        state.marked = None;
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
