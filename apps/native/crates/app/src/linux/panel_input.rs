//! Single-line GPUI input for authored panel fields on Wayland and X11.
use crate::v4_compile::NumberFacts;
use gpui::{prelude::*, *};
use pm_surface::kit::NumericMotion;
use std::{cell::RefCell, ops::Range, rc::Rc};
use zeroize::{Zeroize, Zeroizing};

#[derive(Clone, Debug)]
pub(crate) enum Edit {
    Input(String),
    Commit(String),
    Key(String),
    Enter,
    Cancel,
    Scrub(f64),
    FinishScrub(f64),
}

struct NumberDrag {
    facts: NumberFacts,
    motion: NumericMotion,
    value: Option<f64>,
}

pub(crate) struct Field {
    pub focus: FocusHandle,
    pub text: Zeroizing<String>,
    pub placeholder: String,
    label: String,
    key_events: bool,
    pub disabled: bool,
    /// Show a mask instead of the secret being edited.
    pub secure: bool,
    pub number: Option<NumberFacts>,
    drag: Option<NumberDrag>,
    pub tokens: pm_design::Tokens,
    saved: Zeroizing<String>,
    anchor: usize,
    cursor: usize,
    marked: Option<Range<usize>>,
    layout: Rc<RefCell<Option<(Bounds<Pixels>, ShapedText)>>>,
}

impl EventEmitter<Edit> for Field {}

impl Field {
    pub fn new(text: String, tokens: pm_design::Tokens, cx: &mut Context<Self>) -> Self {
        let len = text.len();
        Self {
            focus: cx.focus_handle().tab_stop(true),
            saved: Zeroizing::new(text.clone()),
            text: Zeroizing::new(text),
            placeholder: String::new(),
            label: String::new(),
            key_events: false,
            disabled: false,
            secure: false,
            number: None,
            drag: None,
            tokens,
            anchor: len,
            cursor: len,
            marked: None,
            layout: Rc::default(),
        }
    }

    pub fn editing_text(&self) -> String {
        self.text.as_str().to_owned()
    }

    pub fn set_label(&mut self, label: &str) {
        self.label = label.to_owned();
    }

    /// Emit uncommitted navigation keys for embedding in a composite control.
    /// Ordinary panel fields leave them bubbling to the panel.
    pub fn set_key_events(&mut self, key_events: bool) {
        self.key_events = key_events;
    }

    pub fn set_value(&mut self, text: &str, cx: &mut Context<Self>) {
        self.set(text.to_owned());
        self.saved = self.text.clone();
        cx.notify();
    }

    pub fn begin_editing_selecting_all(&mut self, cx: &mut Context<Self>) {
        self.anchor = 0;
        self.cursor = self.text.len();
        cx.notify();
    }

    pub fn sync(&mut self, published: String, focused: bool) {
        if self.saved.as_str() != published.as_str() && !focused && self.drag.is_none() {
            self.set(published.clone());
        }
        self.saved = Zeroizing::new(published);
    }

    fn set(&mut self, text: String) {
        self.set_zeroizing(Zeroizing::new(text));
    }

    fn set_zeroizing(&mut self, text: Zeroizing<String>) {
        self.text = text;
        self.anchor = self.text.len();
        self.cursor = self.anchor;
        self.marked = None;
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn from_utf16(&self, range: Range<usize>) -> Range<usize> {
        utf16_to_utf8_offset(&self.text, range.start)..utf16_to_utf8_offset(&self.text, range.end)
    }

    fn to_utf16(&self, range: Range<usize>) -> Range<usize> {
        utf8_to_utf16_offset(&self.text, range.start)..utf8_to_utf16_offset(&self.text, range.end)
    }

    fn replace(&mut self, range: Range<usize>, text: &str) -> Range<usize> {
        let start = range.start;
        if self.secure {
            // Never grow the secure allocation in place: reallocation copies the
            // partial key and frees the old bytes before anything can wipe it.
            // Normalize straight into the fresh allocation too, so no temporary
            // plain `String` owns a partial key. Newlines are one byte, so the
            // normalized insert length is the source length.
            let len = self.text.len() - (range.end - range.start) + text.len();
            let mut next = Zeroizing::new(String::with_capacity(len));
            next.push_str(&self.text[..range.start]);
            for ch in text.chars() {
                next.push(if ch == '\r' || ch == '\n' { ' ' } else { ch });
            }
            next.push_str(&self.text[range.end..]);
            self.text.zeroize();
            self.text = next;
            self.cursor = start + text.len();
        } else {
            let text = text.replace(['\r', '\n'], " ");
            self.text.replace_range(range, &text);
            self.cursor = start + text.len();
        }
        self.anchor = self.cursor;
        start..self.cursor
    }

    pub fn commit(&mut self, cx: &mut Context<Self>) {
        if self.text != self.saved && self.marked.is_none() {
            self.saved = self.text.clone();
            cx.emit(Edit::Commit(self.public_text()));
        }
    }

    fn public_text(&self) -> String {
        if self.secure {
            "*".repeat(self.text.len())
        } else {
            self.text.as_str().to_owned()
        }
    }

    pub fn wipe(&mut self) {
        self.text.zeroize();
        self.text.clear();
        self.saved.zeroize();
        self.saved.clear();
        self.anchor = 0;
        self.cursor = 0;
        self.marked = None;
    }

    fn edited(&self, cx: &mut Context<Self>) {
        cx.emit(Edit::Input(self.public_text()));
        cx.notify();
    }

    fn scrub(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let Some(drag) = &mut self.drag else { return };
        let n = drag.facts;
        let Some(value) = drag.motion.sample(
            event.position.x.into(),
            self.tokens.metrics.drag_threshold.into(),
            n.step,
            n.speed,
            event.modifiers.shift,
            event.modifiers.alt,
            (n.min, n.max),
        ) else {
            return;
        };
        if drag.value == Some(value) {
            return;
        }
        drag.value = Some(value);
        self.set(n.text(value));
        cx.emit(Edit::Scrub(value));
        cx.notify();
    }

    fn end_scrub(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        if let Some(value) = drag.value {
            cx.emit(Edit::FinishScrub(value));
        } else {
            window.focus(&self.focus, cx);
            self.anchor = 0;
            self.cursor = self.text.len();
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        if modifiers.secondary() && !modifiers.alt && !modifiers.shift && self.marked.is_none() {
            match stroke.key.as_str() {
                "a" => {
                    self.anchor = 0;
                    self.cursor = self.text.len();
                }
                "c" | "x" => {
                    if !self.secure {
                        let selected = self.selection();
                        if !selected.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                self.text[selected.clone()].to_owned(),
                            ));
                            if stroke.key == "x" {
                                self.replace(selected, "");
                                self.edited(cx);
                            }
                        }
                    }
                }
                "v" => {
                    let text = if self.secure {
                        cx.read_secure_text_from_clipboard()
                    } else {
                        cx.read_from_clipboard()
                            .and_then(|item| item.text())
                            .map(Zeroizing::new)
                    };
                    if let Some(text) = text {
                        self.replace(self.selection(), &text);
                        self.edited(cx);
                    }
                }
                _ => return,
            }
        } else if !modifiers.secondary()
            && !modifiers.alt
            && !modifiers.platform
            && self.marked.is_none()
        {
            let selection = self.selection();
            let before = self.text[..self.cursor]
                .char_indices()
                .next_back()
                .map_or(0, |(index, _)| index);
            let after = self.text[self.cursor..]
                .chars()
                .next()
                .map_or(self.cursor, |ch| self.cursor + ch.len_utf8());
            match stroke.key.as_str() {
                "left" | "right" | "home" | "end" => {
                    self.cursor = match stroke.key.as_str() {
                        "home" => 0,
                        "end" => self.text.len(),
                        "left" if modifiers.shift || selection.is_empty() => before,
                        "right" if modifiers.shift || selection.is_empty() => after,
                        "left" => selection.start,
                        _ => selection.end,
                    };
                    if !modifiers.shift {
                        self.anchor = self.cursor;
                    }
                }
                "backspace" | "delete" => {
                    let range = if !selection.is_empty() {
                        selection
                    } else if stroke.key == "backspace" {
                        before..self.cursor
                    } else {
                        self.cursor..after
                    };
                    if !range.is_empty() {
                        self.replace(range, "");
                        self.edited(cx);
                    }
                }
                "enter" => {
                    self.commit(cx);
                    cx.emit(Edit::Enter);
                }
                "escape" => {
                    self.set_zeroizing(self.saved.clone());
                    cx.emit(Edit::Cancel);
                }
                "up" | "down" if self.key_events => {
                    cx.emit(Edit::Key(if modifiers.shift {
                        format!("shift{}", stroke.key)
                    } else {
                        stroke.key.clone()
                    }));
                }
                "tab" if self.key_events => {
                    cx.emit(Edit::Key(
                        if modifiers.shift { "backtab" } else { "tab" }.to_owned(),
                    ));
                }
                _ => return,
            }
        } else {
            return;
        }
        cx.notify();
        cx.stop_propagation();
    }
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.from_utf16(range);
        *adjusted = Some(self.to_utf16(bytes.clone()));
        if self.secure {
            let mask = self.public_text();
            let start = bytes.start.min(mask.len());
            let end = bytes.end.min(mask.len()).max(start);
            return Some(mask[start..end].to_owned());
        }
        self.text.get(bytes).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.to_utf16(self.selection()),
            reversed: self.cursor < self.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|range| self.to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            self.edited(cx);
        }
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            let text = Zeroizing::new(text);
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|range| self.from_utf16(range))
            .or(self.marked.take())
            .unwrap_or_else(|| self.selection());
        self.marked = None;
        self.replace(range, text);
        self.edited(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|range| self.from_utf16(range))
            .or(self.marked.take())
            .unwrap_or_else(|| self.selection());
        let marked = self.replace(range, text);
        if let Some(selection) = selection {
            let slice = &self.text[marked.clone()];
            self.anchor = marked.start + utf16_to_utf8_offset(slice, selection.start);
            self.cursor = marked.start + utf16_to_utf8_offset(slice, selection.end);
        }
        self.marked = (!marked.is_empty()).then_some(marked);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.borrow();
        let Some((bounds, text)) = layout.as_ref() else {
            return Some(bounds);
        };
        let range = self.from_utf16(range);
        let a = text
            .visual_position_for_byte_index(range.start, bounds.size.height)?
            .x;
        let b = text
            .visual_position_for_byte_index(range.end, bounds.size.height)?
            .x;
        Some(Bounds::new(
            bounds.origin + point(a.min(b), px(0.)),
            size((a - b).abs().max(px(1.)), bounds.size.height),
        ))
    }

    fn text_input_configuration(
        &mut self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> TextInputConfiguration {
        TextInputConfiguration {
            password: self.secure,
            ..Default::default()
        }
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.borrow();
        let (bounds, text) = layout.as_ref()?;
        let pos = text
            .closest_byte_index_for_pixel_point(point - bounds.origin, bounds.size.height)
            .unwrap_or_else(|edge| edge)
            .min(self.text.len());
        Some(utf8_to_utf16_offset(&self.text, pos))
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bytes = self.from_utf16(range);
        self.anchor = bytes.start;
        self.cursor = bytes.end;
        cx.notify();
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = window.text_style();
        let tokens = &self.tokens;
        let focused = self.focus.is_focused(window) && !self.disabled;
        let placeholder = self.text.is_empty() && !focused;
        let masked;
        let content = if placeholder {
            &self.placeholder
        } else if self.secure {
            masked = "*".repeat(self.text.len());
            &masked
        } else {
            &self.text
        };
        let run = TextRun {
            len: content.len(),
            font: style.font(),
            color: if placeholder {
                rgb_to_hsla(rgb(tokens.colors.muted))
            } else {
                style.color
            },
            ..Default::default()
        };
        let text = window
            .text_system()
            .shape_text(
                content.to_owned(),
                px(tokens.typography.body),
                &[run],
                None,
                Some(1),
            )
            .ok();
        let selected = self.selection();
        let cursor = self.cursor;
        let accent = tokens.colors.focus;
        let selection = tokens.colors.selected_fill;
        let layout = self.layout.clone();
        let focus = self.focus.clone();
        let field = cx.entity();
        let track_scrub = self.drag.is_some();
        div()
            .id("panel-field")
            .role(Role::TextInput)
            .track_focus(&self.focus)
            .when(!self.label.is_empty(), |e| e.aria_label(self.label.clone()))
            .aria_value(self.public_text())
            .aria_disabled(self.disabled)
            .w_full()
            .h(px(tokens.metrics.field))
            .relative()
            .overflow_hidden()
            .when(!self.disabled, |e| {
                e.when_else(
                    self.number.is_some() && !focused,
                    |element| element.cursor(CursorStyle::ResizeLeftRight),
                    |element| element.cursor_text(),
                )
                .on_key_down(cx.listener(Field::key))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |field, event: &MouseDownEvent, window, cx| {
                        if let Some(facts) = field.number
                            && !field.focus.is_focused(window)
                            && event.click_count == 1
                        {
                            window.prevent_default();
                            cx.stop_propagation();
                            field.drag = Some(NumberDrag {
                                facts,
                                motion: NumericMotion::new(event.position.x.into(), facts.value),
                                value: None,
                            });
                            cx.notify();
                            return;
                        }
                        let all = !field.focus.is_focused(window) || event.click_count > 1;
                        window.focus(&field.focus, cx);
                        if all {
                            field.anchor = 0;
                            field.cursor = field.text.len();
                        } else if let Some(at) =
                            field.character_index_for_point(event.position, window, cx)
                        {
                            field.cursor = utf16_to_utf8_offset(&field.text, at);
                            if !event.modifiers.shift {
                                field.anchor = field.cursor;
                            }
                        }
                        cx.notify();
                        cx.stop_propagation();
                    }),
                )
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |mut bounds, (), window, cx| {
                        if track_scrub {
                            let source = field.downgrade();
                            let move_field = source.clone();
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture {
                                    let _ =
                                        move_field.update(cx, |field, cx| field.scrub(event, cx));
                                }
                            });
                            window.on_mouse_event(
                                move |event: &MouseUpEvent, phase, window, cx| {
                                    if phase == DispatchPhase::Capture
                                        && event.button == MouseButton::Left
                                    {
                                        let _ = source
                                            .update(cx, |field, cx| field.end_scrub(window, cx));
                                        cx.stop_propagation();
                                    }
                                },
                            );
                        }
                        if focused {
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, field),
                                cx,
                            );
                        }
                        let Some(text) = text else { return };
                        let x = |index| {
                            text.visual_position_for_byte_index(index, bounds.size.height)
                                .map_or(px(0.), |p| p.x)
                        };
                        let offset = if focused {
                            (x(cursor) - bounds.size.width + px(2.)).max(px(0.))
                        } else {
                            px(0.)
                        };
                        bounds.origin.x -= offset;
                        if focused {
                            let a = x(selected.start);
                            let b = x(selected.end);
                            let (left, width, ink) = if selected.is_empty() {
                                (x(cursor), px(1.), accent)
                            } else {
                                (a.min(b), (a - b).abs(), selection)
                            };
                            let shade = Bounds::new(
                                bounds.origin + point(left, px(2.)),
                                size(width, (bounds.size.height - px(4.)).max(px(0.))),
                            );
                            window.paint_quad(PaintQuad::new(shade).background(rgb(ink)));
                        }
                        let _ = text.paint(
                            bounds.origin,
                            bounds.size.height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        layout.replace(Some((bounds, text)));
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn ime_replaces_a_utf16_range_and_commits_once() {
        let mut app = TestAppContext::single();
        let field =
            app.add_window(|_, cx| Field::new("A😺Z".to_owned(), pm_shell::scale().clone(), cx));
        field
            .update(&mut app, |field, window, cx| {
                field.replace_and_mark_text_in_range(Some(1..3), "k", Some(1..1), window, cx);
                field.replace_and_mark_text_in_range(None, "かな", Some(2..2), window, cx);
                assert_eq!(field.marked_text_range(window, cx), Some(1..3));
                assert_eq!(field.text.as_str(), "AかなZ");
                field.replace_text_in_range(None, "仮名", window, cx);
                assert_eq!(field.marked_text_range(window, cx), None);
                assert_eq!(field.text.as_str(), "A仮名Z");
                for character in ["r", "a", "p", "i", "d"] {
                    field.replace_text_in_range(None, character, window, cx);
                }
                assert_eq!(field.text.as_str(), "A仮名rapidZ");
            })
            .unwrap();
    }

    fn ctrl(key: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    control: true,
                    ..Default::default()
                },
                key: key.into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[::core::prelude::v1::test]
    fn secure_copy_and_cut_are_refused_but_paste_is_accepted() {
        let mut app = TestAppContext::single();
        let field = app.add_window(|_, cx| {
            let mut field = Field::new("sk-test-secret".to_owned(), pm_shell::scale().clone(), cx);
            field.secure = true;
            field
        });
        app.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
        field
            .update(&mut app, |field, window, cx| {
                field.key(&ctrl("a"), window, cx);
                field.key(&ctrl("c"), window, cx);
                assert_eq!(field.text.as_str(), "sk-test-secret");
                field.key(&ctrl("x"), window, cx);
                assert_eq!(field.text.as_str(), "sk-test-secret");
            })
            .unwrap();
        assert_eq!(
            app.read_from_clipboard().and_then(|item| item.text()),
            Some("sentinel".into())
        );
        app.write_to_clipboard(ClipboardItem::new_string("pasted\nkey".into()));
        field
            .update(&mut app, |field, window, cx| {
                field.key(&ctrl("v"), window, cx);
                assert_eq!(field.text.as_str(), "pasted key");
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn secure_text_queries_do_not_reveal_the_secret() {
        let mut app = TestAppContext::single();
        let field = app.add_window(|_, cx| {
            let mut field = Field::new("sk-test-secret".to_owned(), pm_shell::scale().clone(), cx);
            field.secure = true;
            field
        });
        field
            .update(&mut app, |field, window, cx| {
                let mut adjusted = None;
                assert_eq!(
                    field.text_for_range(0..14, &mut adjusted, window, cx),
                    Some("**************".into())
                );
                assert_eq!(adjusted, Some(0..14));
                assert!(field.text_input_configuration(window, cx).password);
                field.secure = false;
                assert!(!field.text_input_configuration(window, cx).password);
                assert_eq!(
                    field.text_for_range(0..14, &mut adjusted, window, cx),
                    Some("sk-test-secret".into())
                );
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn wipe_clears_the_committed_copy_as_well_as_the_edit() {
        let mut app = TestAppContext::single();
        let field = app.add_window(|_, cx| {
            let mut field = Field::new("sk-test-secret".to_owned(), pm_shell::scale().clone(), cx);
            field.secure = true;
            field
        });
        field
            .update(&mut app, |field, window, cx| {
                field.commit(cx);
                field.wipe();
                assert_eq!(field.text.as_str(), "");
                field.key(
                    &KeyDownEvent {
                        keystroke: Keystroke {
                            modifiers: Modifiers::default(),
                            key: "escape".into(),
                            key_char: None,
                        },
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
                assert_eq!(field.text.as_str(), "");
            })
            .unwrap();
    }
}
