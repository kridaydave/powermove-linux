//! GPUI presentation of the shared desktop menu model.
use crate::{keymap, menu};
use gpui::{prelude::*, *};
use pm_design::Tokens;
use std::rc::Rc;

type Available = dyn Fn(&menu::Item, &App) -> bool;
type Dispatch = dyn Fn(&menu::Item, &mut Window, &mut App);
type Recent = dyn Fn(&App) -> Vec<(String, String)>;

pub struct MenuBar {
    menus: Vec<(&'static str, Vec<menu::Item>)>,
    open: Option<usize>,
    available: Rc<Available>,
    dispatch: Rc<Dispatch>,
    recent: Rc<Recent>,
}

impl MenuBar {
    pub fn new(
        available: impl Fn(&menu::Item, &App) -> bool + 'static,
        dispatch: impl Fn(&menu::Item, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::with_recent(available, dispatch, |_| Vec::new())
    }

    pub fn with_recent(
        available: impl Fn(&menu::Item, &App) -> bool + 'static,
        dispatch: impl Fn(&menu::Item, &mut Window, &mut App) + 'static,
        recent: impl Fn(&App) -> Vec<(String, String)> + 'static,
    ) -> Self {
        Self {
            menus: menu::menus(),
            open: None,
            available: Rc::new(available),
            dispatch: Rc::new(dispatch),
            recent: Rc::new(recent),
        }
    }

    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if self.open.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Resolve only commands the host can actually handle. Control is GPUI's
    /// platform-standard modifier on Linux.
    pub fn shortcut(
        &self,
        event: &KeyDownEvent,
        available: impl Fn(&menu::Item) -> bool,
    ) -> Option<menu::Item> {
        let key = &event.keystroke;
        let modifiers = key.modifiers;
        if !modifiers.secondary()
            || modifiers.platform
            || event.is_held
            || event.prefer_character_input
        {
            return None;
        }
        let chord = format!(
            "ctrl+{}{}{}",
            if modifiers.alt { "alt+" } else { "" },
            if modifiers.shift { "shift+" } else { "" },
            key.key
        );
        self.menus
            .iter()
            .flat_map(|(_, items)| items)
            .find(|item| {
                linux_chord(&item.chord).as_deref() == Some(chord.as_str()) && available(item)
            })
            .cloned()
    }

    fn popup(
        &self,
        items: &[menu::Item],
        t: &Tokens,
        max_height: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let inset = t.space.xs;
        let radius = t.radius.lg;
        let dispatch = &self.dispatch;
        let mut rows = Vec::new();
        for item in items {
            rows.push(item.clone());
            if item.command == "openRecent" {
                rows.extend((self.recent)(cx).into_iter().map(|(id, name)| menu::Item {
                    label: format!("  {name}"),
                    command: format!("openRecentProject:{id}"),
                    chord: String::new(),
                    role: None,
                    args: Vec::new(),
                }));
            }
        }
        div()
            .id("desktop-menu")
            .role(Role::Menu)
            .overflow_y_scroll()
            .max_h(max_height)
            .min_w(px(255.))
            .p(px(inset))
            .rounded(px(radius))
            .border_1()
            .border_color(rgb(t.colors.hairline))
            .bg(rgb(t.colors.floating))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.dismiss(cx);
            }))
            .children(rows.iter().enumerate().map(|(index, item)| {
                if item.label.is_empty() {
                    return div()
                        .h(px(1.))
                        .my(px(inset))
                        .bg(rgb(t.colors.separator))
                        .into_any_element();
                }
                let enabled = (self.available)(item, cx);
                let key = linux_chord(&item.chord).map_or_else(String::new, shortcut_label);
                let hint = if item.command == "checkForUpdates" {
                    "Unavailable on Linux".into()
                } else {
                    key
                };
                let item = item.clone();
                let dispatch = dispatch.clone();
                div()
                    .id(index)
                    .role(Role::MenuItem)
                    .h(px(t.metrics.menu_row))
                    .rounded(px(t.radius.nested(radius, inset)))
                    .px(px(t.space.sm))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(t.space.lg))
                    .text_color(rgb(if enabled {
                        t.colors.text
                    } else {
                        t.colors.muted
                    }))
                    .child(item.label.clone())
                    .child(div().text_color(rgb(t.colors.secondary)).child(hint))
                    .when(enabled, |row| {
                        row.cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .hover_style(|s| s.bg(rgb(t.colors.fill)))
                            .focus_visible_style(|s| s.bg(rgb(t.colors.selected_fill)))
                            .on_click(cx.listener(move |bar, _, window, cx| {
                                bar.dismiss(cx);
                                dispatch(&item, window, cx);
                            }))
                    })
                    .into_any_element()
            }))
    }
}

impl Render for MenuBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = crate::scale();
        let max_height = (window.viewport_size().height - px(t.metrics.menu_row + t.space.sm))
            .max(px(t.metrics.menu_row));
        div()
            .id("desktop-menu-bar")
            .role(Role::MenuBar)
            .flex()
            .px(px(t.space.sm))
            .h(px(t.metrics.menu_row))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(t.colors.hairline))
            .text_size(px(t.typography.body))
            .children(self.menus.iter().enumerate().map(|(index, (name, items))| {
                let open = self.open == Some(index);
                div()
                    .id(*name)
                    .role(Role::MenuItem)
                    .relative()
                    .flex()
                    .items_center()
                    .px(px(t.space.sm))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover_style(|s| s.bg(rgb(t.colors.fill)))
                    .focus_visible_style(|s| s.bg(rgb(t.colors.selected_fill)))
                    .on_click(cx.listener(move |bar, _, _, cx| {
                        bar.open = crate::menu_input::opens_after_activation(open).then_some(index);
                        cx.notify();
                    }))
                    .child(*name)
                    .when(open, |trigger| {
                        trigger.bg(rgb(t.colors.fill)).child(
                            div().absolute().top(relative(1.)).left_0().child(
                                deferred(
                                    anchored()
                                        .snap_to_window()
                                        .child(self.popup(items, t, max_height, cx)),
                                )
                                .priority(1),
                            ),
                        )
                    })
            }))
    }
}

fn linux_chord(accelerator: &str) -> Option<String> {
    let chord = keymap::from_accelerator(accelerator)?;
    // A Command+Control combination shares one physical key on Linux.
    if let Some(rest) = chord.strip_prefix("cmd+") {
        return Some(format!(
            "ctrl+{}",
            rest.strip_prefix("ctrl+").unwrap_or(rest)
        ));
    }
    Some(chord)
}

fn shortcut_label(chord: String) -> String {
    let mut label = String::new();
    let mut rest = chord.as_str();
    for (modifier, title) in [("ctrl+", "Ctrl+"), ("alt+", "Alt+"), ("shift+", "Shift+")] {
        if let Some(key) = rest.strip_prefix(modifier) {
            label.push_str(title);
            rest = key;
        }
    }
    if let Some(first) = rest.chars().next() {
        label.extend(first.to_uppercase());
        label.push_str(&rest[first.len_utf8()..]);
    }
    label
}
