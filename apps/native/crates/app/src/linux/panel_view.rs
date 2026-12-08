//! GPUI adapter for accepted V4 publications. The panel worker owns the
//! authored tree and validates input against the generation and revision drawn.
use super::panel_input::{Edit, Field};
use crate::{
    colour_model::Color,
    colour_picker::{self, Picker},
    v4_compile::{Kit, Prepared, TokenTable},
};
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
    cell::Cell,
    collections::{BTreeMap, HashMap, VecDeque},
    sync::Arc,
};

pub(super) struct PanelView {
    runtime: Arc<Builtins>,
    publication: Publication,
    table: TokenTable,
    prepared: Prepared,
    scrolls: HashMap<Id, ScrollHandle>,
    menu: Option<Id>,
    colour: Option<(Id, ColourSlot)>,
    colour_anchors: std::rc::Rc<std::cell::RefCell<HashMap<Id, Bounds<Pixels>>>>,
    scrub_ops: VecDeque<ScrubOp>,
    scrub_gesture: Option<u64>,
    scrub_owner: Option<ScrubOwner>,
    scrub_busy: bool,
    colour_kernel_open: bool,
    colour_listener_tickets: usize,
    fields: HashMap<Id, FieldSlot>,
    split_header: bool,
    inspector_scroll: ScrollHandle,
    dragging: Option<Id>,
    pub viewer: Option<(
        Entity<super::viewer::Canvas>,
        Entity<super::viewer::Timecode>,
    )>,
    #[cfg(test)]
    events: Vec<(Id, SharedString, Value)>,
}

struct FieldSlot {
    field: Entity<Field>,
    binding: Option<SharedString>,
    semantic: Option<SharedString>,
    _events: Subscription,
    _blur: Subscription,
    gesture_open: bool,
}

struct ColourSlot {
    picker: Entity<Picker>,
    target: ColourTarget,
    _events: Subscription,
}

#[derive(Clone)]
struct ColourTarget {
    generation: u64,
    revision: u64,
    semantic: Option<SharedString>,
    binding: Option<SharedString>,
    disabled: bool,
    listener: bool,
    initial: Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScrubOwner {
    Colour,
    Number,
}

enum ScrubOp {
    Begin(Option<String>, ScrubOwner),
    Value(SharedString, Value),
    Finish(bool),
}

fn queued_colour_begin(ops: &VecDeque<ScrubOp>) -> bool {
    ops.iter()
        .any(|op| matches!(op, ScrubOp::Begin(_, ScrubOwner::Colour)))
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
            colour: None,
            colour_anchors: Default::default(),
            scrub_ops: VecDeque::new(),
            scrub_gesture: None,
            scrub_owner: None,
            scrub_busy: false,
            colour_kernel_open: false,
            colour_listener_tickets: 0,
            fields: HashMap::new(),
            split_header,
            inspector_scroll: ScrollHandle::new(),
            dragging: None,
            viewer: None,
            #[cfg(test)]
            events: vec![],
        }
    }

    pub fn install(&mut self, publication: Publication, cx: &mut Context<Self>) {
        if self.publication.generation != publication.generation {
            self.scrolls.clear();
            self.menu = None;
            if let Some((_, slot)) = &self.colour {
                slot.picker
                    .update(cx, |picker, cx| picker.finish_invalidated(true, cx));
            }
            self.fields.clear();
            self.dragging = None;
            self.inspector_scroll = ScrollHandle::new();
        }
        self.prepared = Prepared::new(publication.surface.clone(), &self.table);
        self.fields
            .retain(|id, _| self.prepared.node(*id).is_some());
        self.scrolls
            .retain(|id, _| self.prepared.node(*id).is_some());
        self.colour_anchors
            .borrow_mut()
            .retain(|id, _| self.prepared.node(*id).is_some());
        self.publication = publication;
        self.revalidate_colour(cx);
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
                gesture_open: false,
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
                    if !slot.gesture_open {
                        slot.gesture_open = true;
                        self.scrub_ops
                            .push_back(ScrubOp::Begin(None, ScrubOwner::Number));
                    }
                    self.scrub_ops
                        .push_back(ScrubOp::Value(binding, json!(value)));
                    if finish {
                        slot.gesture_open = false;
                        self.scrub_ops.push_back(ScrubOp::Finish(true));
                    }
                    self.scrub_pump(cx);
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

    pub(super) fn colour_activity_open(&self) -> bool {
        self.colour.is_some() || self.colour_kernel_open || self.colour_listener_tickets > 0
    }

    pub(super) fn settle_colour(&mut self, cx: &mut Context<Self>) -> bool {
        self.revalidate_colour(cx);
        if let Some((_, slot)) = &self.colour {
            slot.picker.update(cx, |picker, cx| picker.finish(true, cx));
        }
        self.colour_activity_open()
    }

    fn revalidate_colour(&mut self, cx: &mut Context<Self>) {
        let stale = self.colour.as_ref().and_then(|(id, slot)| {
            let Some(raw) = self.publication.surface.node(*id) else {
                return Some(slot.picker.clone());
            };
            let Some(node) = self.prepared.node(*id) else {
                return Some(slot.picker.clone());
            };
            if node.component != Some(Component::ColourWell) {
                return Some(slot.picker.clone());
            }
            let listener = raw.listeners.contains_key("change");
            let binding = node
                .binding
                .clone()
                .filter(|_| !node.local_change && !listener);
            (slot.target.semantic != node.semantic
                || slot.target.binding != binding
                || slot.target.disabled != node.disabled
                || slot.target.listener != listener)
                .then_some(slot.picker.clone())
        });
        if let Some(picker) = stale {
            picker.update(cx, |picker, cx| picker.finish_invalidated(true, cx));
        }
    }

    fn scrub_pump(&mut self, cx: &mut Context<Self>) {
        if self.scrub_busy {
            return;
        }
        let Some(mut op) = self.scrub_ops.pop_front() else {
            return;
        };
        while matches!(op, ScrubOp::Value(..))
            && matches!(self.scrub_ops.front(), Some(ScrubOp::Value(..)))
        {
            op = self.scrub_ops.pop_front().unwrap();
        }
        self.scrub_busy = true;
        let runtime = self.runtime.clone();
        let cleanup_runtime = runtime.clone();
        let panel = self.publication.panel.clone();
        let cleanup_panel = panel.clone();
        let gesture = self.scrub_gesture;
        let finishing = matches!(op, ScrubOp::Finish(_));
        let finishing_gesture = finishing.then_some(gesture).flatten();
        let begin_owner = match &op {
            ScrubOp::Begin(_, owner) => Some(*owner),
            _ => None,
        };
        let owner = begin_owner.or(self.scrub_owner);
        if begin_owner.is_some() {
            self.scrub_owner = begin_owner;
        }
        crate::interaction_work::spawn!(cx, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match (op, gesture) {
                        (ScrubOp::Begin(label, _), _) => {
                            let ack = runtime
                                .scrub_begin(&panel, label.as_deref())
                                .map_err(|e| e.to_string())?
                                .await
                                .ok_or("Kernel closed")?
                                .map_err(|e| e.to_string())?;
                            let started = match ack.reply {
                                pm_kernel::Reply::Gesture(id) => id,
                                pm_kernel::Reply::Throw(error) => {
                                    return Err(error.to_string());
                                }
                                _ => return Err("Scrub gesture was refused".to_owned()),
                            };
                            Ok::<(Option<pm_kernel::Ack>, Option<u64>), String>((
                                None,
                                Some(started),
                            ))
                        }
                        (ScrubOp::Value(handle, value), Some(gesture)) => {
                            let ack = runtime
                                .scrub_step(&panel, &handle, gesture, value)
                                .map_err(|e| e.to_string())?
                                .await
                                .ok_or("Kernel closed")?
                                .map_err(|e| e.to_string())?;
                            Ok((Some(ack), Some(gesture)))
                        }
                        (ScrubOp::Value(handle, value), None) => {
                            let begin_ack = runtime
                                .scrub_begin(&panel, None)
                                .map_err(|e| e.to_string())?
                                .await
                                .ok_or("Kernel closed")?
                                .map_err(|e| e.to_string())?;
                            let new_gesture = match begin_ack.reply {
                                pm_kernel::Reply::Gesture(id) => id,
                                pm_kernel::Reply::Throw(error) => {
                                    return Err(error.to_string());
                                }
                                _ => return Err("Scrub gesture was refused".to_owned()),
                            };
                            let step = match runtime.scrub_step(&panel, &handle, new_gesture, value)
                            {
                                Ok(pending) => pending.await,
                                Err(error) => {
                                    if let Ok(pending) =
                                        runtime.scrub_finish(&panel, new_gesture, true)
                                    {
                                        let _ = pending.await;
                                    }
                                    return Err(error.to_string());
                                }
                            };
                            let step_ack = match step {
                                Some(Ok(ack)) => ack,
                                Some(Err(error)) => {
                                    if let Ok(pending) =
                                        runtime.scrub_finish(&panel, new_gesture, true)
                                    {
                                        let _ = pending.await;
                                    }
                                    return Err(error.to_string());
                                }
                                None => {
                                    if let Ok(pending) =
                                        runtime.scrub_finish(&panel, new_gesture, true)
                                    {
                                        let _ = pending.await;
                                    }
                                    return Err("Kernel closed".to_owned());
                                }
                            };
                            Ok((Some(step_ack), Some(new_gesture)))
                        }
                        (ScrubOp::Finish(commit), Some(gesture)) => {
                            let ack = runtime
                                .scrub_finish(&panel, gesture, commit)
                                .map_err(|e| e.to_string())?
                                .await
                                .ok_or("Kernel closed")?
                                .map_err(|e| e.to_string())?;
                            Ok((Some(ack), None))
                        }
                        (ScrubOp::Finish(_), None) => Ok((None, None)),
                    }
                })
                .await;
            let cleanup_gesture = match &result {
                Ok((_, opened)) => (*opened).or(gesture),
                Err(_) => gesture,
            }
            .filter(|_| !finishing);
            let finish_acknowledged = finishing && result.is_ok();
            let updated = this.update(cx, |view, cx| {
                view.scrub_busy = false;
                if finish_acknowledged && finishing_gesture == view.scrub_gesture {
                    view.scrub_gesture = None;
                    view.scrub_owner = None;
                    if owner == Some(ScrubOwner::Colour) && !queued_colour_begin(&view.scrub_ops) {
                        view.colour_kernel_open = false;
                    }
                }
                match result {
                    Ok((ack, opened)) => {
                        if let Some(id) = opened {
                            view.scrub_gesture = Some(id);
                            if begin_owner.is_some() {
                                view.scrub_owner = begin_owner;
                            }
                        }
                        if let Some(ack) = ack
                            && let pm_kernel::Reply::Throw(error) = ack.reply
                        {
                            eprintln!("Panel scrub: {error}");
                        }
                    }
                    Err(error) => {
                        if begin_owner.is_some() {
                            view.scrub_owner = None;
                        }
                        if begin_owner == Some(ScrubOwner::Colour) {
                            view.colour_kernel_open = false;
                        }
                        eprintln!("Panel scrub: {error}");
                    }
                }
                if view.scrub_ops.is_empty()
                    && view.scrub_gesture.is_some()
                    && !view.fields.values().any(|slot| slot.gesture_open)
                    && !view.colour_kernel_open
                {
                    view.scrub_ops.push_back(ScrubOp::Finish(true));
                }
                view.scrub_pump(cx);
            });
            if updated.is_err()
                && let Some(gesture) = cleanup_gesture
            {
                std::thread::spawn(move || {
                    if let Ok(pending) = cleanup_runtime.scrub_finish(&cleanup_panel, gesture, true)
                    {
                        pollster::block_on(async move {
                            let _ = pending.await;
                        });
                    }
                });
            }
        })
        .detach();
    }

    fn control_sample_target(
        &mut self,
        id: Id,
        target: &ColourTarget,
        event: &str,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        self.events.push((id, event.into(), value.clone()));
        let result = if target.listener {
            self.runtime.queue_activation(
                &self.publication.panel,
                target.generation,
                target.revision,
                id,
                target.semantic.as_deref(),
                event,
                EventDetail {
                    value: Some(value),
                    ..Default::default()
                },
                true,
            )
        } else if event == "change"
            && let Some(binding) = target.binding.as_deref()
        {
            self.runtime
                .write_sample(&self.publication.panel, binding, value)
        } else {
            return;
        };
        if let Ok(ticket) = result {
            let listener = target.listener;
            if listener {
                self.colour_listener_tickets += 1;
            }
            cx.spawn(async move |this, cx| {
                let _ = ticket.await;
                if listener {
                    let _ = this.update(cx, |view, _| {
                        view.colour_listener_tickets =
                            view.colour_listener_tickets.saturating_sub(1);
                    });
                }
            })
            .detach();
        }
    }

    fn change_target(
        &mut self,
        id: Id,
        target: &ColourTarget,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        if target.listener {
            self.events.push((id, "change".into(), value.clone()));
        }
        let result = if target.listener {
            self.runtime.queue_activation(
                &self.publication.panel,
                target.generation,
                target.revision,
                id,
                target.semantic.as_deref(),
                "change",
                EventDetail {
                    value: Some(value),
                    ..Default::default()
                },
                false,
            )
        } else if let Some(binding) = target.binding.as_deref() {
            self.runtime.write(&self.publication.panel, binding, value)
        } else {
            return;
        };
        if let Ok(ticket) = result {
            let listener = target.listener;
            if listener {
                self.colour_listener_tickets += 1;
            }
            cx.spawn(async move |this, cx| {
                let _ = ticket.await;
                if listener {
                    let _ = this.update(cx, |view, _| {
                        view.colour_listener_tickets =
                            view.colour_listener_tickets.saturating_sub(1);
                    });
                }
            })
            .detach();
        }
    }

    fn open_colour(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.colour.is_some() {
            return;
        }
        let Some(raw) = self.publication.surface.node(id) else {
            return;
        };
        let Some(node) = self.prepared.node(id) else {
            return;
        };
        if node.disabled {
            return;
        }
        let listener = raw.listeners.contains_key("change");
        let binding = node
            .binding
            .clone()
            .filter(|_| !node.local_change && !listener);
        let undo = raw
            .props
            .get("label")
            .and_then(Value::as_str)
            .and_then(undo_name_of);
        let initial = raw
            .props
            .get("value")
            .cloned()
            .unwrap_or_else(|| json!("#808080"));
        let color = raw
            .props
            .get("value")
            .and_then(Value::as_str)
            .and_then(|text| Color::parse_draft(text, "Hex", 1.))
            .unwrap_or(Color([0.5, 0.5, 0.5, 1.]));
        let target = ColourTarget {
            generation: self.publication.generation,
            revision: self.publication.surface.revision(),
            semantic: node.semantic.clone(),
            binding,
            disabled: node.disabled,
            listener,
            initial,
        };
        let picker = cx.new(|cx| {
            Picker::new(
                color,
                self.table.tokens.clone(),
                window,
                colour_picker::portal_sample_source(),
                cx,
            )
        });
        let event_target = target.clone();
        let bound_edit = Cell::new(false);
        let events = cx.subscribe(&picker, move |view, _, edit, cx| {
            if !view.colour.as_ref().is_some_and(|(open, _)| *open == id) {
                return;
            }
            let target = event_target.clone();
            match edit {
                colour_picker::Edit::Begin if target.binding.is_some() => {
                    bound_edit.set(true);
                    view.colour_kernel_open = true;
                    view.scrub_ops
                        .push_back(ScrubOp::Begin(undo.clone(), ScrubOwner::Colour));
                    view.scrub_pump(cx);
                }
                colour_picker::Edit::Value(hex) => {
                    if let Some(binding) = target.binding.clone() {
                        view.scrub_ops
                            .push_back(ScrubOp::Value(binding, json!(hex)));
                        view.scrub_pump(cx);
                    } else {
                        view.control_sample_target(id, &target, "change", json!(hex), cx);
                    }
                }
                colour_picker::Edit::CancelDrag => {
                    if bound_edit.replace(false) {
                        while matches!(view.scrub_ops.back(), Some(ScrubOp::Value(..))) {
                            view.scrub_ops.pop_back();
                        }
                        view.scrub_ops.push_back(ScrubOp::Finish(false));
                        view.scrub_pump(cx);
                    } else if target.binding.is_none() {
                        let initial = target.initial.clone();
                        view.control_sample_target(id, &target, "change", initial, cx);
                    }
                }
                colour_picker::Edit::Finish(commit) => {
                    if !commit && target.binding.is_none() {
                        let initial = target.initial.clone();
                        view.change_target(id, &target, initial, cx);
                    }
                    if bound_edit.replace(false) {
                        view.scrub_ops.push_back(ScrubOp::Finish(*commit));
                        view.scrub_pump(cx);
                    }
                    view.colour = None;
                    cx.notify();
                }
                colour_picker::Edit::Begin | colour_picker::Edit::Sample => {}
            }
        });
        self.colour = Some((
            id,
            ColourSlot {
                picker,
                target,
                _events: events,
            },
        ));
        cx.notify();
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

    fn send(&mut self, target: Id, event: &str, detail: EventDetail, cx: &mut Context<Self>) {
        #[cfg(test)]
        if let Some(value) = detail.value.clone() {
            self.events.push((target, event.into(), value));
        }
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
        if let Kit::Swatch { color, keyline } = &node.kit {
            let side = px(tokens.metrics.field - 2. * tokens.space.xs);
            let mut chip = div()
                .size(side)
                .rounded(px(tokens
                    .radius
                    .nested(tokens.metrics.inner_radius, tokens.space.xs)))
                .shadow(vec![BoxShadow {
                    color: pm_shell::kit::ink(*keyline, 1.).into(),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(tokens.metrics.border),
                    inset: true,
                }]);
            if let Some(color) = color {
                chip = chip.bg(rgb(*color));
            }
            element = element.child(chip);
            let anchors = self.colour_anchors.clone();
            element = element.relative().child(
                canvas(
                    move |bounds, _, _| {
                        anchors.borrow_mut().insert(id, bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
                .size_full(),
            );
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
        let colour_well = node.component == Some(Component::ColourWell);
        if !node.disabled
            && (popup || toggle || colour_well || node.events.click || node.events.double_click)
        {
            let wash = tokens.colors.hover;
            element = element
                .cursor_pointer()
                .focusable()
                .tab_stop(node.tab_index.unwrap_or(0) >= 0)
                .hover_style(move |style| style.bg(rgb(wash)))
                .on_click(cx.listener(move |view, click: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if popup {
                        view.menu = (view.menu != Some(id)).then_some(id);
                        cx.notify();
                    } else if colour_well {
                        view.open_colour(id, window, cx);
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
        let viewport = window.viewport_size();
        let colour = self.colour.as_ref().map(|(id, slot)| {
            let bounds = self
                .colour_anchors
                .borrow()
                .get(id)
                .copied()
                .unwrap_or_default();
            let width = px(tokens.metrics.color_picker_width);
            let height = px(tokens.metrics.color_picker_plane_height
                + tokens.metrics.control
                + 2. * tokens.space.md
                + tokens.space.sm);
            let margin = px(tokens.space.lg);
            let gap = px(tokens.space.sm);
            let x = (bounds.origin.x + bounds.size.width - width)
                .max(margin)
                .min((viewport.width - width - margin).max(margin));
            let below = bounds.origin.y + bounds.size.height + gap;
            let y = if below + height <= viewport.height - margin {
                below
            } else {
                (bounds.origin.y - gap - height).max(margin)
            };
            deferred(
                anchored()
                    .position(point(x, y))
                    .snap_to_window()
                    .child(slot.picker.clone()),
            )
            .priority(3)
        });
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
            .when_some(colour, |element, colour| element.child(colour))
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

fn undo_name_of(label: &str) -> Option<String> {
    let name = label
        .strip_suffix(" colour")
        .or_else(|| label.strip_suffix(" color"))
        .unwrap_or(label)
        .trim();
    (!name.is_empty()).then(|| name.to_owned())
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

#[cfg(test)]
mod tests {
    use super::*;
    use pm_surface::{Commit, Listener, Op, Surface};
    use serde_json::Map;

    fn colour_publication(change_listener: bool) -> Publication {
        let mut surface = Surface::default();
        let mut props = Map::new();
        props.insert("data-pm-component".into(), json!("colour-well"));
        props.insert("control".into(), json!("color"));
        props.insert("binding".into(), json!("colour"));
        props.insert("label".into(), json!("Colour"));
        props.insert("value".into(), json!("#FF0000"));
        let mut listeners = pm_surface::Listeners::new();
        if change_listener {
            listeners.insert(
                "change".into(),
                Listener {
                    bubble: true,
                    ..Default::default()
                },
            );
        }
        surface
            .apply(Commit {
                base_revision: 0,
                ops: vec![
                    Op::Create {
                        id: 1,
                        r#type: "button".into(),
                    },
                    Op::InsertBefore {
                        parent: 0,
                        id: 1,
                        before: None,
                    },
                    Op::SetProps {
                        id: 1,
                        patch: props,
                    },
                    Op::SetListeners {
                        id: 1,
                        flags: listeners,
                    },
                ],
            })
            .unwrap();
        Publication {
            panel: "colour-test".into(),
            generation: 1,
            surface: Arc::new(surface),
        }
    }

    fn runtime() -> (pm_kernel::KernelActor, Arc<Builtins>) {
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let runtime = Builtins::application(actor.handle(), || {}, None).unwrap();
        (actor, Arc::new(runtime))
    }

    #[::core::prelude::v1::test]
    fn colour_popover_streams_live_change_and_cancel_restores() {
        let cx = &mut TestAppContext::single();
        let (actor, runtime) = runtime();
        let (view, vcx) = cx.add_window_view(|_, _cx| {
            PanelView::new(
                runtime.clone(),
                colour_publication(true),
                pm_shell::scale().clone(),
                false,
            )
        });
        vcx.run_until_parked();
        let at = view
            .read_with(vcx, |view, _| view.colour_anchors.borrow().get(&1).copied())
            .expect("colour well anchor")
            .center();
        vcx.simulate_click(at, Modifiers::none());
        let picker = view
            .read_with(vcx, |view, _| {
                view.colour.as_ref().map(|(_, slot)| slot.picker.clone())
            })
            .expect("colour popover");
        picker.update(vcx, |picker, cx| picker.edit_rgba([0., 1., 0., 1.], cx));
        vcx.run_until_parked();
        assert_eq!(
            view.read_with(vcx, |view, _| view.events.clone()),
            vec![(1, "change".into(), json!("#00FF00"))]
        );
        picker.update(vcx, |picker, cx| picker.finish(false, cx));
        vcx.run_until_parked();
        assert_eq!(
            view.read_with(vcx, |view, _| view.events.clone()),
            vec![
                (1, "change".into(), json!("#00FF00")),
                (1, "change".into(), json!("#FF0000")),
            ]
        );
        assert!(view.read_with(vcx, |view, _| view.colour.is_none()));
        runtime.close();
        actor.shutdown();
    }

    #[::core::prelude::v1::test]
    fn colour_popover_revalidates_binding_across_same_generation_rebuild() {
        let cx = &mut TestAppContext::single();
        let (actor, runtime) = runtime();
        let publication = colour_publication(false);
        let (view, vcx) = cx.add_window_view(|_, _cx| {
            PanelView::new(
                runtime.clone(),
                publication.clone(),
                pm_shell::scale().clone(),
                false,
            )
        });
        vcx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_colour(1, window, cx));
        });
        assert!(view.read_with(vcx, |view, _| view.colour.is_some()));

        let mut unchanged = (*publication.surface).clone();
        unchanged
            .apply(Commit {
                base_revision: unchanged.revision(),
                ops: vec![Op::SetProps {
                    id: 1,
                    patch: Map::from_iter([("tabIndex".into(), json!(0))]),
                }],
            })
            .unwrap();
        vcx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.install(
                    Publication {
                        panel: publication.panel.clone(),
                        generation: publication.generation,
                        surface: Arc::new(unchanged.clone()),
                    },
                    cx,
                );
            });
        });
        assert!(view.read_with(vcx, |view, _| view.colour.is_some()));

        let mut rebound = unchanged;
        rebound
            .apply(Commit {
                base_revision: rebound.revision(),
                ops: vec![Op::SetProps {
                    id: 1,
                    patch: Map::from_iter([("binding".into(), json!("other.colour"))]),
                }],
            })
            .unwrap();
        vcx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.install(
                    Publication {
                        panel: publication.panel.clone(),
                        generation: publication.generation,
                        surface: Arc::new(rebound),
                    },
                    cx,
                );
            });
        });
        vcx.run_until_parked();
        assert!(view.read_with(vcx, |view, _| view.colour.is_none()));
        runtime.close();
        actor.shutdown();
    }

    #[::core::prelude::v1::test]
    fn colour_popover_binding_edit_uses_one_gesture_channel() {
        let cx = &mut TestAppContext::single();
        let (actor, runtime) = runtime();
        let (view, vcx) = cx.add_window_view(|_, _cx| {
            PanelView::new(
                runtime.clone(),
                colour_publication(false),
                pm_shell::scale().clone(),
                false,
            )
        });
        vcx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_colour(1, window, cx));
        });
        let picker = view
            .read_with(vcx, |view, _| {
                view.colour.as_ref().map(|(_, slot)| slot.picker.clone())
            })
            .expect("colour popover");
        picker.update(vcx, |picker, cx| {
            picker.edit_rgba([0., 1., 0., 1.], cx);
            picker.edit_rgba([0., 0., 1., 1.], cx);
        });
        assert!(view.read_with(vcx, |view, _| view.colour_kernel_open));
        assert!(view.read_with(vcx, |view, _| view.events.is_empty()));
        picker.update(vcx, |picker, cx| picker.finish(true, cx));
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            vcx.run_until_parked();
            if view.read_with(vcx, |view, _| {
                !view.colour_kernel_open && view.colour.is_none()
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "colour gesture did not settle");
            std::thread::sleep(Duration::from_millis(2));
        }
        runtime.close();
        actor.shutdown();
    }
    fn solid_project() -> String {
        r##"{"id":"colour-integration","name":"Colour integration","compId":"c","w":640,"h":360,"fps":30,"dur":3,"bg":"#000000","backgroundFill":{"type":"none","angle":0,"stops":[]},"colorDepth":16,"assets":{},"comps":{},"layers":[{"id":"l0","type":"solid","name":"Solid","from":0,"dur":3,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]},"position.x":{"v":0,"kf":[]},"position.y":{"v":0,"kf":[]},"anchor.x":{"v":0,"kf":[]},"anchor.y":{"v":0,"kf":[]},"scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]}},"d":{"w":80,"h":40,"color":"#FF0000"},"fx":[]}]}"##
            .to_owned()
    }

    fn inspector_runtime() -> (
        pm_kernel::KernelActor,
        Arc<Builtins>,
        Publication,
        pm_kernel::KernelHandle,
    ) {
        use std::time::{Duration, Instant};
        let project = "colour-integration";
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let kernel = actor.handle();
        kernel
            .open(
                project,
                pm_kernel::OpenSource::Untitled(pm_model::json::parse(&solid_project()).unwrap()),
            )
            .wait()
            .unwrap()
            .unwrap();
        kernel
            .call(
                project,
                pm_kernel::Request::new(
                    pm_kernel::Caller::native(),
                    pm_kernel::SelectionCall::Layers {
                        ids: vec!["l0".into()],
                        add: false,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let mut runtime = Builtins::new(kernel.clone(), project, || {}).unwrap();
        runtime.update_facts(json!({"time":0,"playing":false,"stage":[640.,360.]}));
        let mounted = runtime.mount("inspector").unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(result) = mounted.try_take() {
                result.expect("Properties mount");
                break;
            }
            assert!(Instant::now() < deadline, "Properties mount timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        let publication = loop {
            let found = runtime.take_publications().into_iter().rev().find(|p| {
                p.surface.nodes().values().any(|n| {
                    n.props.get("data-pm-component") == Some(&json!("colour-well"))
                        && n.props.get("binding").and_then(Value::as_str).is_some()
                })
            });
            if let Some(publication) = found {
                break publication;
            }
            assert!(
                Instant::now() < deadline,
                "Properties never published a bound colour well"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        (actor, Arc::new(runtime), publication, kernel)
    }

    fn colour_well_id(publication: &Publication) -> Id {
        publication
            .surface
            .nodes()
            .values()
            .find(|n| {
                n.props.get("data-pm-component") == Some(&json!("colour-well"))
                    && n.props.get("binding").and_then(Value::as_str).is_some()
            })
            .expect("bound colour well")
            .id
    }

    #[::core::prelude::v1::test]
    fn colour_popover_kernel_gesture_commits_once_and_cancel_restores() {
        use std::time::{Duration, Instant};
        let cx = &mut TestAppContext::single();
        let (actor, runtime, publication, kernel) = inspector_runtime();
        let well = colour_well_id(&publication);
        let (view, vcx) = cx.add_window_view(|_, _cx| {
            PanelView::new(
                runtime.clone(),
                publication,
                pm_shell::scale().clone(),
                false,
            )
        });
        vcx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_colour(well, window, cx));
        });
        let picker = view
            .read_with(vcx, |view, _| {
                view.colour.as_ref().map(|(_, slot)| slot.picker.clone())
            })
            .expect("colour popover");
        let before = kernel
            .published("colour-integration")
            .unwrap()
            .history
            .entries;
        picker.update(vcx, |picker, cx| {
            picker.edit_rgba([0., 1., 0., 1.], cx);
            picker.edit_rgba([0., 0., 1., 0.5], cx);
        });
        picker.update(vcx, |picker, cx| picker.finish(true, cx));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vcx.run_until_parked();
            if kernel
                .published("colour-integration")
                .unwrap()
                .history
                .entries
                == before + 1
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "colour gesture did not commit as one undo step"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        let committed = kernel
            .published("colour-integration")
            .unwrap()
            .snapshot
            .root()
            .unwrap()
            .to_value();

        vcx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_colour(well, window, cx));
        });
        let picker = view
            .read_with(vcx, |view, _| {
                view.colour.as_ref().map(|(_, slot)| slot.picker.clone())
            })
            .expect("reopened colour popover");
        picker.update(vcx, |picker, cx| {
            picker.edit_rgba([1., 1., 0., 1.], cx);
            picker.finish(false, cx);
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vcx.run_until_parked();
            let published = kernel.published("colour-integration").unwrap();
            if published.snapshot.root().unwrap().to_value() == committed {
                assert_eq!(published.history.entries, before + 1);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "colour cancellation did not restore the committed value"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        runtime.close();
        actor.shutdown();
    }

    #[::core::prelude::v1::test]
    fn colour_popover_cancel_then_immediate_drag_serializes_independent_gestures() {
        use std::time::{Duration, Instant};
        let cx = &mut TestAppContext::single();
        let (actor, runtime, publication, kernel) = inspector_runtime();
        let well = colour_well_id(&publication);
        let (view, vcx) = cx.add_window_view(|_, _cx| {
            PanelView::new(
                runtime.clone(),
                publication,
                pm_shell::scale().clone(),
                false,
            )
        });
        vcx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_colour(well, window, cx));
        });
        let picker = view
            .read_with(vcx, |view, _| {
                view.colour.as_ref().map(|(_, slot)| slot.picker.clone())
            })
            .expect("colour popover");
        let before = kernel
            .published("colour-integration")
            .unwrap()
            .history
            .entries;
        picker.update(vcx, |picker, cx| {
            picker.edit_rgba([0., 1., 0., 1.], cx);
            picker.cancel_active_edit_for_test(cx);
            picker.edit_rgba([0., 0., 1., 1.], cx);
            picker.finish(true, cx);
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vcx.run_until_parked();
            let published = kernel.published("colour-integration").unwrap();
            let text = format!("{:?}", published.snapshot.root().unwrap().to_value());
            if published.history.entries == before + 1 {
                assert!(text.contains("#0000FF") || text.contains("#0000ff"));
                break;
            }
            assert!(
                Instant::now() < deadline,
                "cancelled gesture overtook the immediate committed drag"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        runtime.close();
        actor.shutdown();
    }

    #[::core::prelude::v1::test]
    fn an_older_colour_finish_does_not_close_a_queued_colour_gesture() {
        let mut ops = VecDeque::new();
        assert!(!queued_colour_begin(&ops));
        ops.push_back(ScrubOp::Begin(None, ScrubOwner::Number));
        assert!(!queued_colour_begin(&ops));
        ops.push_back(ScrubOp::Begin(None, ScrubOwner::Colour));
        assert!(queued_colour_begin(&ops));
    }

    #[::core::prelude::v1::test]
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
