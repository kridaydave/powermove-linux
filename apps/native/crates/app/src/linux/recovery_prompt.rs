//! Keyboard-operable interrupted-save recovery prompt on Linux.
use gpui::{prelude::*, *};

pub(super) struct RecoveryPrompt {
    title: String,
    detail: String,
    selected: usize,
    focus: FocusHandle,
    open_focus: FocusHandle,
    cancel_focus: FocusHandle,
    answer: async_channel::Sender<usize>,
    tokens: pm_design::Tokens,
}

impl RecoveryPrompt {
    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.answer.try_send(index);
        window.remove_window();
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => self.choose(1, window, cx),
            "enter" | "space" => {
                let selected = self.selected;
                self.choose(selected, window, cx);
            }
            "left" | "right" | "tab" => {
                self.selected = 1 - self.selected;
                cx.notify();
            }
            _ => {}
        }
    }
}

fn button(
    id: &'static str,
    label: &'static str,
    index: usize,
    selected: bool,
    focus: FocusHandle,
    other_focus: FocusHandle,
    tokens: &pm_design::Tokens,
    cx: &mut Context<RecoveryPrompt>,
) -> Stateful<Div> {
    let label = SharedString::from(label);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .track_focus(&focus)
        .flex()
        .items_center()
        .justify_center()
        .h(px(30.))
        .w(px(128.))
        .px(px(tokens.space.md))
        .rounded(px(tokens.radius.md))
        .bg(rgb(if selected {
            tokens.colors.selected_fill
        } else {
            tokens.colors.fill
        }))
        .text_size(px(12.))
        .text_color(rgb(tokens.colors.text))
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(tokens.colors.text))
                .child(label),
        )
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .hover_style(|style| style.bg(rgb(tokens.colors.fill_strong)))
        .focus_visible_style(|style| style.bg(rgb(tokens.colors.selected_fill)))
        .on_click(cx.listener(move |prompt, _, window, cx| {
            prompt.choose(index, window, cx);
        }))
        .on_key_down(
            cx.listener(move |prompt, event: &KeyDownEvent, window, cx| {
                let handled = match event.keystroke.key.as_str() {
                    "enter" | "space" => {
                        prompt.choose(index, window, cx);
                        true
                    }
                    "left" | "right" | "tab" => {
                        prompt.selected = 1 - index;
                        window.focus(&other_focus, cx);
                        cx.notify();
                        true
                    }
                    "escape" => {
                        prompt.choose(1, window, cx);
                        true
                    }
                    _ => false,
                };
                if handled {
                    cx.stop_propagation();
                }
            }),
        )
}

impl Render for RecoveryPrompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = &self.tokens;
        let client = matches!(window.window_decorations(), Decorations::Client { .. });
        let mut root = div()
            .id("linux-recovery-prompt")
            .track_focus(&self.focus)
            .focusable()
            .tab_stop(true)
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(tokens.colors.window))
            .text_color(rgb(tokens.colors.text));
        if client {
            root = root.child(
                div()
                    .h(px(tokens.metrics.menu_row))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .px(px(tokens.space.md))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                    .child(self.title.clone()),
            );
        }
        let mut body = div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(tokens.space.md))
            .p(px(tokens.space.lg))
            .child(
                div()
                    .text_size(px(tokens.typography.title))
                    .child(self.title.clone()),
            );
        for line in self.detail.lines() {
            body = body.child(
                div()
                    .text_size(px(tokens.typography.body))
                    .text_color(rgb(tokens.colors.muted))
                    .child(line.to_owned()),
            );
        }
        root.child(
            body.child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(tokens.space.sm))
                    .child(button(
                        "open-version",
                        "Open This Version",
                        0,
                        self.selected == 0,
                        self.open_focus.clone(),
                        self.cancel_focus.clone(),
                        tokens,
                        cx,
                    ))
                    .child(button(
                        "cancel",
                        "Cancel",
                        1,
                        self.selected == 1,
                        self.cancel_focus.clone(),
                        self.open_focus.clone(),
                        tokens,
                        cx,
                    )),
            ),
        )
    }
}

/// Open the recovery choice as a small dialog. The receiver gets 0 for
/// "Open This Version" and 1 for cancellation; closing the dialog drops the
/// sender without installing anything.
pub(super) fn open(
    title: String,
    detail: String,
    answer: async_channel::Sender<usize>,
    parent: &mut Window,
    cx: &mut App,
) -> bool {
    let tokens = pm_shell::scale().clone();
    let bounds = Bounds::centered(None, size(px(500.), px(260.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        kind: WindowKind::Dialog,
        parent: Some(parent.window_handle()),
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some(pm_shell::linux::APP_ID.into()),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        window.set_window_title(&title);
        cx.new(|cx| {
            let focus = cx.focus_handle();
            let open_focus = cx.focus_handle();
            let cancel_focus = cx.focus_handle();
            window.focus(&open_focus, cx);
            RecoveryPrompt {
                title,
                detail,
                selected: 0,
                focus,
                open_focus,
                cancel_focus,
                answer,
                tokens,
            }
        })
    })
    .is_ok()
}
