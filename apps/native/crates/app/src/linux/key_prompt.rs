//! Settings › Providers' secure API-key prompt on Linux.
use super::panel_input::Field;
use gpui::{prelude::*, *};
use pm_agents::account::Accounts;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    OpenAi,
    Anthropic,
}

pub(super) struct KeyPrompt {
    kind: Kind,
    accounts: Arc<Accounts>,
    field: Entity<Field>,
    error: Option<String>,
    tokens: pm_design::Tokens,
}

impl KeyPrompt {
    fn save(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.field.read(cx).text.trim().to_owned();
        match self.kind {
            Kind::OpenAi => {
                // Codex saves the key in its own operating-system credential
                // store on the account worker.
                self.accounts.connect_openai_key(key);
                window.remove_window();
            }
            Kind::Anthropic => match self.accounts.set_anthropic_key(key) {
                Ok(()) => window.remove_window(),
                Err(error) => {
                    self.error = Some(error);
                    cx.notify();
                }
            },
        }
    }

    fn cancel(&mut self, _: &ClickEvent, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }
}

fn button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    tokens: &pm_design::Tokens,
    cx: &mut Context<KeyPrompt>,
    click: fn(&mut KeyPrompt, &ClickEvent, &mut Window, &mut Context<KeyPrompt>),
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .items_center()
        .justify_center()
        .h(px(29.))
        .px(px(tokens.space.md))
        .rounded(px(tokens.radius.md))
        .bg(rgb(tokens.colors.fill))
        .text_size(px(12.))
        .text_color(rgb(if enabled { tokens.colors.text } else { tokens.colors.muted }))
        .child(label)
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover_style(|style| style.bg(rgb(tokens.colors.fill_strong)))
                .focus_visible_style(|style| style.bg(rgb(tokens.colors.selected_fill)))
                .on_click(cx.listener(click))
        })
}

impl Render for KeyPrompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = &self.tokens;
        let client = matches!(window.window_decorations(), Decorations::Client { .. });
        let (title, line) = match self.kind {
            Kind::OpenAi => (
                "Add OpenAI API Key",
                "Codex saves this key in its operating-system credential store.",
            ),
            Kind::Anthropic => (
                "Add Anthropic API Key",
                "Powermove saves this key in the desktop Secret Service.",
            ),
        };
        let mut root = div()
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
                    .child(title),
            );
        }
        root
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(tokens.space.md))
                    .p(px(tokens.space.lg))
                    .child(div().text_size(px(tokens.typography.title)).child(title))
                    .child(
                        div()
                            .text_size(px(tokens.typography.body))
                            .text_color(rgb(tokens.colors.muted))
                            .child(line),
                    )
                    .child(self.field.clone())
                    .when_some(self.error.clone(), |root, error| {
                        root.child(
                            div()
                                .text_size(px(tokens.typography.body))
                                .text_color(rgb(tokens.colors.danger))
                                .child(error),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(tokens.space.sm))
                            .child(button("cancel", "Cancel", true, tokens, cx, KeyPrompt::cancel))
                            .child(button("save", "Save", true, tokens, cx, KeyPrompt::save)),
                    ),
            )
    }
}

/// Open the secure key sheet as a small dialog. The action names are the
/// macOS ones (`providerKey.openai` / `providerKey.anthropic`); Settings does
/// not know which platform fulfilled them.
pub(super) fn open(
    kind: Kind,
    accounts: Arc<Accounts>,
    parent: &mut Window,
    cx: &mut App,
) {
    let tokens = pm_shell::scale().clone();
    let bounds = Bounds::centered(None, size(px(430.), px(260.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        kind: WindowKind::Dialog,
        parent: Some(parent.window_handle()),
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some(pm_shell::linux::APP_ID.into()),
        ..Default::default()
    };
    cx.defer(move |cx| {
        if let Err(error) = cx.open_window(options, move |window, cx| {
            window.set_window_title(match kind {
                Kind::OpenAi => "Add OpenAI API Key",
                Kind::Anthropic => "Add Anthropic API Key",
            });
            cx.new(|cx| {
                let field = cx.new(|cx| {
                    let mut field = Field::new(String::new(), tokens.clone(), cx);
                    field.secure = true;
                    field.placeholder = placeholder(kind).into();
                    field
                });
                let focus = field.read(cx).focus.clone();
                window.focus(&focus, cx);
                KeyPrompt {
                    kind,
                    accounts,
                    field,
                    error: None,
                    tokens,
                }
            })
        }) {
            eprintln!("Provider key prompt: {error}");
        }
    });
}

fn placeholder(kind: Kind) -> &'static str {
    match kind {
        Kind::OpenAi => "sk-…",
        Kind::Anthropic => "sk-ant-…",
    }
}
