//! GPUI adapter for accepted V4 publications. The panel worker owns the
//! authored tree and validates input against the generation and revision drawn.
use super::panel_input::{Edit, Field};
use crate::v4_compile::{Kit, Prepared, TokenTable};
use gpui::{prelude::*, *};
use pm_builtins::{Builtins, Publication};
use pm_design::Tokens;
use pm_surface::{
    Id,
    events::{DragData, DragEffect, EventDetail},
    kit::Component,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

pub(super) struct PanelView {
    runtime: Arc<Builtins>,
    publication: Publication,
    table: TokenTable,
    prepared: Prepared,
    scrolls: HashMap<Id, ScrollHandle>,
    menu: Option<Id>,
    fields: HashMap<Id, FieldSlot>,
    split_header: bool,
    inspector_scroll: ScrollHandle,
    dragging: Option<Id>,
    pub viewer: Option<(
        Entity<super::viewer::Canvas>,
        Entity<super::viewer::Timecode>,
    )>,
}

struct FieldSlot {
    field: Entity<Field>,
    binding: Option<SharedString>,
    semantic: Option<SharedString>,
    _events: Subscription,
    _blur: Subscription,
    scrub: Option<async_channel::Sender<(f64, bool)>>,
}

impl PanelView {
    pub fn new(
        runtime: Arc<Builtins>,
        publication: Publication,
        tokens: Tokens,
        split_header: bool,
    ) -> Self {
        let table = TokenTable::new(tokens);
        let prepared = Prepared::new(publication.surface.clone(), &table);
        Self {
            runtime,
            publication,
            table,
            prepared,
            scrolls: HashMap::new(),
            menu: None,
            fields: HashMap::new(),
            split_header,
            inspector_scroll: ScrollHandle::new(),
            dragging: None,
            viewer: None,
        }
    }

    pub fn install(&mut self, publication: Publication, cx: &mut Context<Self>) {
        if self.publication.generation != publication.generation {
            self.scrolls.clear();
            self.menu = None;
            self.fields.clear();
            self.dragging = None;
            self.inspector_scroll = ScrollHandle::new();
        }
        self.prepared = Prepared::new(publication.surface.clone(), &self.table);
        self.fields
            .retain(|id, _| self.prepared.node(*id).is_some());
        self.scrolls
            .retain(|id, _| self.prepared.node(*id).is_some());
        self.publication = publication;
        cx.notify();
    }

    pub fn header(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = self.prepared.header?;
        Some(self.element(id, None, window, cx))
    }

    fn editable(
        &mut self,
        node: &crate::v4_compile::NodeView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Field>> {
        let id = node.id;
        let raw = self.publication.surface.node(id)?;
        if raw.r#type != "input"
            || matches!(node.kit, Kit::Secure)
            || (node.number.is_none() && raw.input.is_none())
            || !["input", "change", "keydown"]
                .iter()
                .any(|key| raw.listeners.contains_key(*key))
                && node.binding.is_none()
        {
            return None;
        }
        let text = node
            .number
            .map(|facts| facts.text(facts.value))
            .or_else(|| raw.input.as_ref().map(|input| input.displayed.clone()))
            .unwrap_or_default();
        let placeholder = raw
            .props
            .get("metadata")
            .and_then(|m| m["placeholder"].as_str())
            .unwrap_or_default()
            .to_owned();
        if self
            .fields
            .get(&id)
            .is_some_and(|slot| slot.binding != node.binding || slot.semantic != node.semantic)
        {
            self.fields.remove(&id);
        }
        if let Some(slot) = self.fields.get(&id) {
            slot.field.update(cx, |field, _| {
                field.sync(text, field.focus.is_focused(window));
                field.placeholder = placeholder;
                field.disabled = node.disabled;
                field.number = node.number;
            });
            return Some(slot.field.clone());
        }
        let mut blur = None;
        let field = cx.new(|cx| {
            let mut field = Field::new(text, self.table.tokens.clone(), cx);
            field.placeholder = placeholder;
            field.disabled = node.disabled;
            field.number = node.number;
            blur = Some(cx.on_blur(&field.focus, window, |field, _, cx| field.commit(cx)));
            field
        });
        let events = cx.subscribe(&field, move |view, source, edit, cx| {
            if view
                .fields
                .get(&id)
                .is_some_and(|slot| slot.field == source)
            {
                view.field_event(id, edit, cx);
            }
        });
        self.fields.insert(
            id,
            FieldSlot {
                field: field.clone(),
                binding: node.binding.clone(),
                semantic: node.semantic.clone(),
                _events: events,
                _blur: blur.expect("created with field"),
                scrub: None,
            },
        );
        Some(field)
    }

    fn field_event(&mut self, id: Id, edit: &Edit, cx: &mut Context<Self>) {
        let Some(raw) = self.publication.surface.node(id) else {
            return;
        };
        let Some(node) = self.prepared.node(id) else {
            return;
        };
        if node.disabled {
            return;
        }
        match edit {
            Edit::Input(text) if raw.listeners.contains_key("input") => {
                self.send(
                    id,
                    "input",
                    EventDetail {
                        value: Some(json!(text)),
                        ..Default::default()
                    },
                    cx,
                );
            }
            Edit::Scrub(value) | Edit::FinishScrub(value) => {
                let finish = matches!(edit, Edit::FinishScrub(_));
                if let Some(binding) = node.binding.clone().filter(|_| !node.local_change) {
                    let Some(slot) = self.fields.get_mut(&id) else {
                        return;
                    };
                    let send = slot.scrub.get_or_insert_with(|| {
                        let (send, receive) = async_channel::bounded(1);
                        let runtime = self.runtime.clone();
                        let panel = self.publication.panel.clone();
                        cx.background_spawn(async move {
                            if let Err(error) = scrub(runtime, panel, binding, receive).await {
                                eprintln!("Number control: {error}");
                            }
                        })
                        .detach();
                        send
                    });
                    let _ = send.force_send((*value, finish));
                    if finish {
                        slot.scrub = None;
                    }
                } else if finish {
                    self.send(
                        id,
                        "change",
                        EventDetail {
                            value: Some(json!(value)),
                            ..Default::default()
                        },
                        cx,
                    );
                } else if node.commit_on_release
                    && let Some(number) = node.number
                {
                    self.send(
                        id,
                        "input",
                        EventDetail {
                            value: Some(json!(number.text(*value))),
                            ..Default::default()
                        },
                        cx,
                    );
                }
            }
            Edit::Commit(text) => {
                let value = if let Some(number) = node.number {
                    let Ok(value) = text.parse::<f64>() else {
                        return;
                    };
                    if !value.is_finite() {
                        return;
                    }
                    json!(value.max(number.min).min(number.max))
                } else {
                    json!(text)
                };
                if raw.listeners.contains_key("change") {
                    self.send(
                        id,
                        "change",
                        EventDetail {
                            value: Some(value),
                            ..Default::default()
                        },
                        cx,
                    );
                } else if let Some(binding) = node.binding.as_deref()
                    && let Ok(ticket) = self.runtime.write(&self.publication.panel, binding, value)
                {
                    cx.spawn(async move |_, _| {
                        let _ = ticket.await;
                    })
                    .detach();
                }
            }
            Edit::Enter | Edit::Cancel if raw.listeners.contains_key("keydown") => {
                let key = if matches!(edit, Edit::Enter) {
                    "Enter"
                } else {
                    "Escape"
                };
                self.send(
                    id,
                    "keydown",
                    EventDetail {
                        key: Some(key.into()),
                        ..Default::default()
                    },
                    cx,
                );
            }
            _ => {}
        }
    }

    pub fn end_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.dragging.take() {
            self.send(id, "dragend", EventDetail::default(), cx);
        }
    }

    pub fn scroll_to_start(&mut self, cx: &mut Context<Self>) {
        for scroll in self.scrolls.values() {
            scroll.set_offset(point(px(0.), px(0.)));
        }
        cx.notify();
    }

    fn send(&self, target: Id, event: &str, detail: EventDetail, cx: &mut Context<Self>) {
        let result = self.runtime.queue_activation(
            &self.publication.panel,
            self.publication.generation,
            self.publication.surface.revision(),
            target,
            self.prepared
                .node(target)
                .and_then(|node| node.semantic.as_deref()),
            event,
            detail,
            event == "input",
        );
        if let Ok(ticket) = result {
            let panel = self.publication.panel.clone();
            cx.spawn(async move |_, _| {
                if let Err(error) = ticket.await {
                    eprintln!("Panel {panel} event: {error}");
                }
            })
            .detach();
        }
    }

    fn element(
        &mut self,
        id: Id,
        skip: Option<Id>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(node) = self
            .prepared
            .node(id)
            .cloned()
            .filter(|n| !n.hidden && skip != Some(id))
        else {
            return div().into_any_element();
        };
        let field = self.editable(&node, window, cx);
        let raw = self.publication.surface.node(id).expect("compiled node");
        let tokens = &self.table.tokens;
        let mut element = div().id(("v4-linux", id));
        *element.style() = node.style.clone();
        if let Some(ax) = &node.ax {
            element = element
                .when_some(ax.role, |e, role| e.role(role))
                .when_some(ax.label.clone(), |e, label| e.aria_label(label))
                .when_some(ax.value.clone(), |e, value| e.aria_value(value))
                .when_some(ax.selected, |e, selected| e.aria_selected(selected))
                .when_some(ax.expanded, |e, expanded| e.aria_expanded(expanded))
                .aria_disabled(ax.disabled);
        }
        if node.scroll_y || node.scroll_x {
            element = element
                .track_scroll(self.scrolls.entry(id).or_default())
                .when(node.scroll_y, |e| e.overflow_y_scroll())
                .when(node.scroll_x, |e| e.overflow_x_scroll());
        }
        if let Some(symbol) = node.symbol.as_deref() {
            element = element.child(pm_shell::symbol::symbol(
                symbol,
                node.symbol_size,
                pm_shell::symbol::Weight::Regular,
                tokens.colors.secondary,
                window,
            ));
        }
        if let Some((canvas, clock)) = &self.viewer {
            match node.semantic.as_deref() {
                Some("viewer.canvas") => {
                    return element
                        .min_h_0()
                        .overflow_hidden()
                        .child(div().absolute().inset_0().child(canvas.clone()))
                        .into_any_element();
                }
                Some("viewer.time") => return element.child(clock.clone()).into_any_element(),
                _ => {}
            }
        }
        if let Some(field) = field {
            return element.child(field).into_any_element();
        }
        // A picture the host made (a Project panel thumbnail): it fills the
        // node, cropped to its shape; until it exists the node shows its fill.
        if let Some(path) = node
            .resource
            .as_ref()
            .and_then(|key| crate::media_thumbs::resolve(key))
        {
            let mut picture =
                img(path)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(if node.contain {
                        ObjectFit::Contain
                    } else {
                        ObjectFit::Cover
                    });
            picture.style().corner_radii = node.style.corner_radii.clone();
            element = element.child(picture);
        }
        if let Some(thumbnail) = node.vector_thumbnail {
            element = element.child(thumbnail.element(tokens));
        }

        let options = raw.props.get("options").and_then(Value::as_array);
        let popup = node.component == Some(Component::PopUpButton) && options.is_some();
        let label = if popup {
            let selected = raw.props.get("value");
            options
                .into_iter()
                .flatten()
                .find(|option| option.get("v") == selected)
                .and_then(|option| option["label"].as_str())
                .or_else(|| raw.props.get("label").and_then(Value::as_str))
                .map(SharedString::from)
        } else {
            node.text
                .or_else(|| node.rich.map(|rich| rich.text))
                .or_else(|| node.number.map(|number| number.text(number.value).into()))
                .or_else(|| {
                    (node.children.is_empty() && node.symbol.is_none())
                        .then(|| {
                            raw.props
                                .get("label")
                                .and_then(Value::as_str)
                                .map(SharedString::from)
                        })
                        .flatten()
                })
        };
        let toggle = matches!(
            node.component,
            Some(Component::Checkbox | Component::Switch | Component::Toggle)
        ) && raw.listeners.contains_key("change");
        let checked = raw.props.get("value") == Some(&Value::Bool(true));
        if matches!(node.kit, Kit::Check(_)) || toggle {
            let on = match node.kit {
                Kit::Check(on) => on,
                _ => checked,
            };
            element = element.child(match on {
                true => "✓",
                false => "□",
            });
        }
        if let Some(label) = label {
            element = element.child(label);
        }
        if popup {
            element = element.child("▾");
        }
        if !node.disabled && (popup || toggle || node.events.click || node.events.double_click) {
            let wash = tokens.colors.hover;
            element = element
                .cursor_pointer()
                .focusable()
                .tab_stop(node.tab_index.unwrap_or(0) >= 0)
                .hover_style(move |style| style.bg(rgb(wash)))
                .on_click(cx.listener(move |view, click: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if popup {
                        view.menu = (view.menu != Some(id)).then_some(id);
                        cx.notify();
                    } else {
                        let count = click.click_count();
                        let event = if toggle {
                            "change"
                        } else if node.events.double_click && count >= 2 {
                            "doubleclick"
                        } else if node.events.click {
                            "click"
                        } else {
                            return;
                        };
                        let mut detail = pointer(click.position(), click.modifiers());
                        detail.click_count = Some(count as u64);
                        detail.value = toggle.then_some(json!(!checked));
                        view.send(id, event, detail, cx);
                    }
                }));
        }
        if !node.disabled && node.events.drag_start {
            let drag = PanelDrag {
                panel: self.publication.panel.clone(),
                label: raw
                    .props
                    .get("metadata")
                    .and_then(|metadata| metadata["dragLabel"].as_str())
                    .map(SharedString::from)
                    .or_else(|| node.ax.as_ref().and_then(|ax| ax.label.clone()))
                    .unwrap_or_else(|| "Media".into()),
                item: node.drag_item,
                tokens: tokens.clone(),
            };
            let view = cx.entity().downgrade();
            element = element.on_drag(drag, move |drag, _, _, cx| {
                let view = view.clone();
                cx.defer(move |cx| {
                    let _ = view.update(cx, |view, cx| {
                        view.dragging = Some(id);
                        view.send(id, "dragstart", EventDetail::default(), cx);
                    });
                });
                cx.new(|_| drag.clone())
            });
        }
        if !node.disabled && node.events.context_menu {
            element = element.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let mut detail = pointer(event.position, event.modifiers);
                    detail.button = Some(2);
                    view.send(id, "contextmenu", detail, cx);
                }),
            );
        }
        if popup && self.menu == Some(id) {
            element = element.relative().child(
                div().absolute().top(relative(1.)).right_0().child(
                    deferred(anchored().snap_to_window().child(self.options(
                        id,
                        options.into_iter().flatten(),
                        cx,
                    )))
                    .priority(2),
                ),
            );
        }
        // File-manager drops reach targets that take files; the window's own
        // drop handler imports anything landing elsewhere. The panel's own
        // item drags use the same target for moves (into a bin).
        if !node.disabled && node.events.file_drop {
            let target = rgb(self.table.tokens.colors.selected_fill);
            let panel = self.publication.panel.clone();
            let own = move |drag: &PanelDrag| drag.panel == panel;
            let own_over = own.clone();
            element = element
                .on_drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(target))
                .on_drop(cx.listener(move |view, paths: &ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    view.send(
                        id,
                        "drop",
                        file_drop(paths.paths(), window.modifiers().alt),
                        cx,
                    );
                }))
                .on_drag_over::<PanelDrag>(move |style, drag, _, _| {
                    if own_over(drag) {
                        style.bg(target)
                    } else {
                        style
                    }
                })
                .on_drop(cx.listener(move |view, drag: &PanelDrag, window, cx| {
                    if !own(drag) {
                        return;
                    }
                    cx.stop_propagation();
                    let detail = EventDetail {
                        alt_key: Some(window.modifiers().alt),
                        ..Default::default()
                    };
                    view.send(id, "dragover", detail.clone(), cx);
                    view.send(id, "drop", detail, cx);
                    view.end_drag(cx);
                }));
        }
        element
            .children(
                node.children
                    .into_iter()
                    .filter(|child| !popup && Some(*child) != skip)
                    .map(|child| self.element(child, skip, window, cx)),
            )
            .into_any_element()
    }

    fn options<'a>(
        &self,
        id: Id,
        options: impl Iterator<Item = &'a Value>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let tokens = &self.table.tokens;
        let inset = tokens.space.xs;
        let radius = tokens.radius.lg;
        div()
            .id("v4-linux-options")
            .role(Role::Menu)
            .p(px(inset))
            .rounded(px(radius))
            .bg(rgb(tokens.colors.floating))
            .shadow(pm_shell::kit::shadows(tokens, pm_design::Elevation::Menu))
            .max_h(px(320.))
            .min_w(px(155.))
            .overflow_y_scroll()
            .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                view.menu = None;
                cx.notify();
            }))
            .children(options.enumerate().filter_map(|(index, option)| {
                let label = option["label"].as_str()?.to_owned();
                let value = option.get("v")?.clone();
                let enabled = option["disabled"] != true;
                Some(
                    div()
                        .id(index)
                        .role(Role::MenuItem)
                        .aria_disabled(!enabled)
                        .px(px(tokens.space.sm))
                        .h(px(tokens.metrics.menu_row))
                        .flex()
                        .items_center()
                        .rounded(px(tokens.radius.nested(radius, inset)))
                        .text_color(rgb(if enabled {
                            tokens.colors.text
                        } else {
                            tokens.colors.muted
                        }))
                        .child(label)
                        .when(enabled, |row| {
                            row.cursor_pointer()
                                .hover_style(|style| style.bg(rgb(tokens.colors.hover)))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    cx.stop_propagation();
                                    view.menu = None;
                                    view.send(
                                        id,
                                        "change",
                                        EventDetail {
                                            value: Some(value.clone()),
                                            ..Default::default()
                                        },
                                        cx,
                                    );
                                    cx.notify();
                                }))
                        }),
                )
            }))
    }
}

impl Render for PanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let skip = self.prepared.header.filter(|_| self.split_header);
        let ids = self
            .publication
            .surface
            .node(0)
            .map(|root| root.children.clone())
            .unwrap_or_default();
        let tokens = &self.table.tokens;
        div()
            .id("v4-linux-panel")
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .when_else(
                self.publication.panel == "inspector",
                |element| {
                    element
                        .track_scroll(&self.inspector_scroll)
                        .overflow_y_scroll()
                },
                |element| element.overflow_hidden(),
            )
            .text_size(px(tokens.typography.body))
            .text_color(rgb(tokens.colors.text))
            .children(ids.into_iter().map(|id| {
                let content = self.element(id, skip, window, cx);
                if self.publication.panel == "inspector" {
                    div().flex_shrink_0().child(content).into_any_element()
                } else {
                    content
                }
            }))
    }
}

/// A file drop as the panel's JS reads it (`public.file-url`, as on the web).
fn file_drop(paths: &[std::path::PathBuf], alt: bool) -> EventDetail {
    const FILES: &str = "public.file-url";
    let files = paths
        .iter()
        .map(|path| json!(path.to_string_lossy()))
        .collect();
    EventDetail {
        alt_key: Some(alt),
        drag: Some(DragData {
            types: vec![FILES.into()],
            data: BTreeMap::from([(FILES.to_owned(), Value::Array(files))]),
            effect: DragEffect::Copy,
        }),
        ..Default::default()
    }
}

fn pointer(at: Point<Pixels>, modifiers: Modifiers) -> EventDetail {
    EventDetail {
        x: Some(f64::from(f32::from(at.x))),
        y: Some(f64::from(f32::from(at.y))),
        button: Some(0),
        shift_key: Some(modifiers.shift),
        alt_key: Some(modifiers.alt),
        meta_key: Some(modifiers.secondary()),
        ctrl_key: Some(modifiers.control),
        ..Default::default()
    }
}

#[derive(Clone)]
pub(crate) struct PanelDrag {
    pub panel: String,
    pub label: SharedString,
    pub item: Option<SharedString>,
    tokens: Tokens,
}

impl Render for PanelDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let tokens = &self.tokens;
        div()
            .px(px(tokens.space.sm))
            .py(px(tokens.space.xs))
            .rounded(px(tokens.radius.sm))
            .bg(rgb(tokens.colors.floating))
            .border_1()
            .border_color(rgb(tokens.colors.separator))
            .text_color(rgb(tokens.colors.text))
            .text_size(px(tokens.typography.body))
            .child(self.label.clone())
    }
}

async fn scrub(
    runtime: Arc<Builtins>,
    panel: String,
    binding: SharedString,
    receive: async_channel::Receiver<(f64, bool)>,
) -> anyhow::Result<()> {
    let ack = runtime
        .scrub_begin(&panel, None)?
        .await
        .ok_or_else(|| anyhow::anyhow!("The project closed"))??;
    let pm_kernel::Reply::Gesture(gesture) = ack.reply else {
        anyhow::bail!("Could not begin a property gesture");
    };
    let result = async {
        let mut last = None;
        while let Ok((value, finish)) = receive.recv().await {
            if last != Some(value) {
                let ack = runtime
                    .scrub_step(&panel, &binding, gesture, json!(value))?
                    .await
                    .ok_or_else(|| anyhow::anyhow!("The project closed"))??;
                if let pm_kernel::Reply::Throw(error) = ack.reply {
                    return Err(anyhow::anyhow!("{error}"));
                }
                last = Some(value);
            }
            if finish {
                return Ok(true);
            }
        }
        Ok(false)
    }
    .await;
    let commit = matches!(result, Ok(true));
    runtime
        .scrub_finish(&panel, gesture, commit)?
        .await
        .ok_or_else(|| anyhow::anyhow!("The project closed"))??;
    result.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::file_drop;
    use serde_json::json;

    #[test]
    fn a_file_drop_carries_paths_under_the_key_the_project_panel_reads() {
        let detail = file_drop(&["/a b/clip.mov".into(), "/c.png".into()], true);
        assert_eq!(detail.alt_key, Some(true));
        let drag = detail.drag.unwrap();
        assert_eq!(drag.types, ["public.file-url"]);
        assert_eq!(
            drag.data["public.file-url"],
            json!(["/a b/clip.mov", "/c.png"])
        );
    }
}
