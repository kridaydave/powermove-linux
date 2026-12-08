//! Embedded GPUI sheets on Linux. The portable model lives in `seams::sheet`;
//! this presenter owns only controls, placement and event translation.

use super::panel_input::{Edit as FieldEdit, Field};
use crate::colour_model::Color;
use crate::colour_picker::{self, Picker};
use crate::seams::modal::{ModalHost, ModalId, ModalPlacement};
use crate::seams::sheet::{
    EditPolicy, OpenSheetHandle, SheetBlueprint, SheetError, SheetEvent, SheetHost, SheetId,
    SheetKeyCommand, SheetNoteKind, SheetRowNote, SheetRowSpec, sheet_key_action,
};
use crate::seams::window::WindowRef;
use crate::surfaces::dialog_model::Surface;
use crate::surfaces::sheet_layout::SheetLayout;
use gpui::{prelude::*, *};
use std::collections::BTreeMap;
use std::{cell::RefCell, rc::Rc};

#[derive(Clone)]
struct SheetState {
    owner: WindowRef,
    blueprint: SheetBlueprint,
    first: Option<String>,
    first_focused: bool,
    events: async_channel::Sender<SheetEvent>,
    text: BTreeMap<String, String>,
    edit: BTreeMap<String, EditPolicy>,
    popups: BTreeMap<String, usize>,
    swatches: BTreeMap<String, String>,
    seeded_swatches: BTreeMap<String, String>,
    enabled: BTreeMap<String, bool>,
    descriptions: BTreeMap<String, (String, u32)>,
    marks: BTreeMap<String, (Option<usize>, u32)>,
    toggles: BTreeMap<String, bool>,
    writes: BTreeMap<String, u64>,
}

impl SheetState {
    fn new(
        owner: WindowRef,
        blueprint: SheetBlueprint,
        first: Option<&str>,
        events: async_channel::Sender<SheetEvent>,
    ) -> Self {
        let mut text = BTreeMap::new();
        let mut edit = BTreeMap::new();
        let mut popups = BTreeMap::new();
        let mut swatches = BTreeMap::new();
        let mut enabled = BTreeMap::new();
        let mut toggles = BTreeMap::new();
        for row in &blueprint.rows {
            match row {
                SheetRowSpec::Text(row) => {
                    text.insert(row.id.clone(), row.value.clone());
                    edit.insert(row.id.clone(), row.edit);
                    enabled.insert(row.id.clone(), row.enabled);
                }
                SheetRowSpec::Number(row) => {
                    text.insert(row.id.clone(), row.value.clone());
                    edit.insert(row.id.clone(), row.edit);
                    enabled.insert(row.id.clone(), row.enabled);
                }
                SheetRowSpec::Pair(row) => {
                    text.insert(row.first.id.clone(), row.first.value.clone());
                    text.insert(row.second.id.clone(), row.second.value.clone());
                    edit.insert(row.first.id.clone(), row.edit);
                    edit.insert(row.second.id.clone(), row.edit);
                    enabled.insert(row.first.id.clone(), row.enabled);
                    enabled.insert(row.second.id.clone(), row.enabled);
                    if let Some(button) = &row.trailing_button {
                        enabled.insert(button.id.clone(), button.enabled);
                        toggles.insert(button.id.clone(), button.selected);
                    }
                }
                SheetRowSpec::Editor(row) => {
                    text.insert(row.id.clone(), row.value.clone());
                    edit.insert(row.id.clone(), row.edit);
                }
                SheetRowSpec::Popup(row) => {
                    popups.insert(row.id.clone(), row.selected);
                    enabled.insert(row.id.clone(), row.enabled);
                }
                SheetRowSpec::Swatch(row) => {
                    swatches.insert(row.id.clone(), row.value.clone());
                    enabled.insert(row.id.clone(), row.enabled);
                }
                SheetRowSpec::Button(button) => {
                    enabled.insert(button.id.clone(), button.enabled);
                    toggles.insert(button.id.clone(), button.selected);
                }
            }
        }
        let seeded_swatches = swatches.clone();
        Self {
            owner,
            blueprint,
            first: first.map(str::to_owned),
            first_focused: false,
            events,
            text,
            edit,
            popups,
            swatches,
            seeded_swatches,
            enabled,
            descriptions: BTreeMap::new(),
            marks: BTreeMap::new(),
            toggles,
            writes: BTreeMap::new(),
        }
    }

    fn send(&self, event: SheetEvent) {
        let _ = self.events.try_send(event);
    }

    fn key_actions(&self) -> Option<(String, String)> {
        if !self.blueprint.sheet_keys {
            return None;
        }
        let mut submit = None;
        let mut cancel = None;
        for row in &self.blueprint.rows {
            if let SheetRowSpec::Button(button) = row {
                if button.default {
                    submit = Some(button.id.clone());
                }
                if button.cancel {
                    cancel = Some(button.id.clone());
                }
            }
        }
        Some((submit?, cancel?))
    }

    fn button_enabled(&self, id: &str) -> bool {
        self.enabled.get(id).copied().unwrap_or_else(|| {
            self.blueprint
                .button(id)
                .is_some_and(|button| button.enabled)
        })
    }
}

#[derive(Default)]
struct SheetRegistry {
    sheets: BTreeMap<SheetId, Rc<RefCell<SheetState>>>,
    owners: BTreeMap<u64, SheetId>,
    modal_placements: BTreeMap<ModalId, ModalPlacement>,
    modal_active: BTreeMap<u64, ModalId>,
    next_modal: u64,
}

/// The embedded Linux modal owner. GPUI is immediate-mode: content is handed
/// to the shell for the frame in which it is presented, while this registry
/// retains ownership, placement and dismissal state across frames.
pub struct EmbeddedModalHost {
    registry: Rc<RefCell<SheetRegistry>>,
}

impl EmbeddedModalHost {
    fn new(registry: Rc<RefCell<SheetRegistry>>) -> Self {
        Self { registry }
    }
}

impl ModalHost for EmbeddedModalHost {
    fn reserve(&mut self, placement: ModalPlacement) -> ModalId {
        let mut registry = self.registry.borrow_mut();
        registry.next_modal += 1;
        let id = ModalId(registry.next_modal);
        registry.modal_placements.insert(id, placement);
        id
    }

    fn present(&mut self, id: ModalId, _content: AnyElement, _cx: &mut App) {
        let mut registry = self.registry.borrow_mut();
        if let Some(placement) = registry.modal_placements.get(&id) {
            let owner = placement.owner().key();
            registry.modal_active.insert(owner, id);
        }
    }

    fn update(&mut self, id: ModalId, content: AnyElement, cx: &mut App) {
        self.present(id, content, cx);
    }

    fn dismiss(&mut self, id: ModalId, _cx: &mut App) {
        let mut registry = self.registry.borrow_mut();
        if let Some(placement) = registry.modal_placements.remove(&id) {
            let owner = placement.owner().key();
            if registry.modal_active.get(&owner) == Some(&id) {
                registry.modal_active.remove(&owner);
            }
        }
    }

    fn active(&self, owner: &WindowRef) -> Option<ModalId> {
        self.registry
            .borrow()
            .modal_active
            .get(&owner.key())
            .copied()
    }
}

struct FieldSlot {
    field: Entity<Field>,
    applied_write: u64,
    _events: Subscription,
    _blur: Subscription,
}

struct ColourSlot {
    picker: Entity<Picker>,
    _events: Subscription,
}

pub struct LinuxSheetHost {
    registry: Rc<RefCell<SheetRegistry>>,
    presenter: Entity<SheetPresenter>,
    next: u64,
}

impl LinuxSheetHost {
    pub fn new(tokens: pm_design::Tokens, cx: &mut App) -> Self {
        let registry = Rc::new(RefCell::new(SheetRegistry::default()));
        let presenter_registry = registry.clone();
        let presenter = cx.new(|cx| SheetPresenter::new(presenter_registry, tokens, cx));
        Self {
            registry,
            presenter,
            next: 0,
        }
    }

    pub fn modal(&self) -> EmbeddedModalHost {
        EmbeddedModalHost::new(self.registry.clone())
    }

    pub fn modal_element(&self) -> Option<AnyElement> {
        (!self.registry.borrow().sheets.is_empty()).then(|| {
            div()
                .absolute()
                .inset_0()
                .child(self.presenter.clone())
                .into_any_element()
        })
    }

    pub fn notify(&self, cx: &mut App) {
        self.presenter.update(cx, |_, cx| cx.notify());
    }

    #[cfg(test)]
    pub fn presenter(&self) -> Entity<SheetPresenter> {
        self.presenter.clone()
    }

    fn state(&self, sheet: SheetId) -> Option<Rc<RefCell<SheetState>>> {
        self.registry.borrow().sheets.get(&sheet).cloned()
    }

    fn unsupported_rows(sheet: &SheetBlueprint) -> Result<(), SheetError> {
        for row in &sheet.rows {
            if matches!(row, SheetRowSpec::Editor(_)) {
                return Err(SheetError::UnsupportedRow("editor"));
            }
        }
        Ok(())
    }
}

impl SheetHost for LinuxSheetHost {
    fn open_surface(
        &mut self,
        _owner: &WindowRef,
        _surface: Surface,
        _first: Option<&str>,
    ) -> Result<OpenSheetHandle, SheetError> {
        Err(SheetError::UnsupportedRow("surface"))
    }

    fn open_blueprint(
        &mut self,
        owner: &WindowRef,
        blueprint: SheetBlueprint,
        first: Option<&str>,
    ) -> Result<OpenSheetHandle, SheetError> {
        blueprint.validate()?;
        Self::unsupported_rows(&blueprint)?;
        let owner_key = owner.key();
        let mut registry = self.registry.borrow_mut();
        if registry.owners.contains_key(&owner_key) {
            return Err(SheetError::OwnerBusy);
        }
        self.next += 1;
        let id = SheetId(self.next);
        let (events, rx) = async_channel::unbounded();
        let state = Rc::new(RefCell::new(SheetState::new(
            owner.clone(),
            blueprint,
            first,
            events,
        )));
        registry.next_modal += 1;
        let modal = ModalId(registry.next_modal);
        registry
            .modal_placements
            .insert(modal, ModalPlacement::Sheet(owner.clone()));
        registry.modal_active.insert(owner_key, modal);
        registry.sheets.insert(id, state);
        registry.owners.insert(owner_key, id);
        Ok(OpenSheetHandle { id, events: rx })
    }

    fn text(&self, sheet: SheetId, id: &str) -> String {
        self.state(sheet)
            .and_then(|state| state.borrow().text.get(id).cloned())
            .unwrap_or_default()
    }

    fn popup(&self, sheet: SheetId, id: &str) -> Option<usize> {
        self.state(sheet)
            .and_then(|state| state.borrow().popups.get(id).copied())
    }

    fn select(&mut self, sheet: SheetId, id: &str, index: usize) {
        if let Some(state) = self.state(sheet) {
            state.borrow_mut().popups.insert(id.into(), index);
        }
    }

    fn set_text(&mut self, sheet: SheetId, id: &str, value: &str) {
        if let Some(state) = self.state(sheet) {
            let mut state = state.borrow_mut();
            state.text.insert(id.into(), value.into());
            *state.writes.entry(id.into()).or_insert(0) += 1;
        }
    }

    fn enable(&mut self, sheet: SheetId, id: &str, enabled: bool) {
        if let Some(state) = self.state(sheet) {
            state.borrow_mut().enabled.insert(id.into(), enabled);
        }
    }

    fn describe(&mut self, sheet: SheetId, id: &str, text: &str, rgb: u32) {
        if let Some(state) = self.state(sheet) {
            state
                .borrow_mut()
                .descriptions
                .insert(id.into(), (text.into(), rgb));
        }
    }

    fn mark(&mut self, sheet: SheetId, id: &str, utf16_offset: Option<usize>, rgb: u32) {
        if let Some(state) = self.state(sheet) {
            state
                .borrow_mut()
                .marks
                .insert(id.into(), (utf16_offset, rgb));
        }
    }

    fn changed_colour(&self, sheet: SheetId, id: &str) -> Option<String> {
        let state = self.state(sheet)?;
        let state = state.borrow();
        let colour = state.swatches.get(id)?;
        (state.seeded_swatches.get(id) != Some(colour)).then_some(colour.clone())
    }

    fn close(&mut self, sheet: SheetId) {
        let mut registry = self.registry.borrow_mut();
        if let Some(state) = registry.sheets.remove(&sheet) {
            let owner = state.borrow().owner.key();
            if registry.owners.get(&owner) == Some(&sheet) {
                registry.owners.remove(&owner);
            }
            if let Some(modal) = registry.modal_active.remove(&owner) {
                registry.modal_placements.remove(&modal);
            }
        }
    }
}

pub struct SheetPresenter {
    registry: Rc<RefCell<SheetRegistry>>,
    tokens: pm_design::Tokens,
    fields: BTreeMap<String, FieldSlot>,
    popup: Option<String>,
    colour: Option<(String, ColourSlot)>,
    #[cfg(test)]
    pub probes: Rc<RefCell<Vec<(String, Bounds<Pixels>)>>>,
}

impl SheetPresenter {
    fn new(
        registry: Rc<RefCell<SheetRegistry>>,
        tokens: pm_design::Tokens,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            registry,
            tokens,
            fields: BTreeMap::new(),
            popup: None,
            colour: None,
            #[cfg(test)]
            probes: Rc::default(),
        }
    }

    fn active(&self) -> Option<(SheetId, Rc<RefCell<SheetState>>)> {
        self.registry
            .borrow()
            .sheets
            .iter()
            .next()
            .map(|(id, state)| (*id, state.clone()))
    }

    fn send_action(registry: &Rc<RefCell<SheetRegistry>>, sheet: SheetId, action: &str) {
        Self::send_event(registry, sheet, SheetEvent::Action(action.into()));
    }

    fn send_event(registry: &Rc<RefCell<SheetRegistry>>, sheet: SheetId, event: SheetEvent) {
        if let Some(state) = registry.borrow().sheets.get(&sheet) {
            state.borrow().send(event);
        }
    }

    fn send_key_action(registry: &Rc<RefCell<SheetRegistry>>, sheet: SheetId, action: &str) {
        if let Some(state) = registry.borrow().sheets.get(&sheet)
            && state.borrow().button_enabled(action)
        {
            state.borrow().send(SheetEvent::Action(action.into()));
        }
    }

    fn field_event(
        &mut self,
        sheet: SheetId,
        id: String,
        edit: &FieldEdit,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.registry.borrow().sheets.get(&sheet).cloned() else {
            return;
        };
        let (event, key_event) = {
            let mut state = state.borrow_mut();
            match edit {
                FieldEdit::Input(value) => {
                    state.text.insert(id.clone(), value.clone());
                    let policy = state
                        .edit
                        .get(&id)
                        .copied()
                        .unwrap_or(EditPolicy::CONTINUOUS);
                    (
                        policy.continuous.then_some(SheetEvent::Changed {
                            id: id.clone(),
                            value: value.clone(),
                        }),
                        None,
                    )
                }
                FieldEdit::Commit(value) => {
                    state.text.insert(id.clone(), value.clone());
                    (
                        Some(SheetEvent::Committed {
                            id: id.clone(),
                            value: value.clone(),
                        }),
                        None,
                    )
                }
                FieldEdit::Enter => (None, Some(SheetKeyCommand::Submit)),
                FieldEdit::Cancel => (None, Some(SheetKeyCommand::Cancel)),
                FieldEdit::Key(_) | FieldEdit::Scrub(_) | FieldEdit::FinishScrub(_) => (None, None),
            }
            .pipe(|(event, key)| {
                let key_action = key.and_then(|command| {
                    sheet_key_action(state.key_actions().as_ref(), command).map(str::to_owned)
                });
                (event, key_action)
            })
        };
        if let Some(event) = event {
            state.borrow().send(event);
        }
        if let Some(action) = key_event {
            Self::send_key_action(&self.registry, sheet, &action);
        }
        cx.notify();
    }

    fn ensure_field(
        &mut self,
        sheet: SheetId,
        id: &str,
        value: &str,
        secure: bool,
        enabled: bool,
        write: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Field> {
        if let Some(slot) = self.fields.get_mut(id) {
            let publish = slot.applied_write != write;
            slot.applied_write = write;
            let field = slot.field.clone();
            field.update(cx, |field, cx| {
                field.disabled = !enabled;
                field.secure = secure;
                if publish {
                    field.set_value(value, cx);
                }
            });
            let _ = window;
            return field;
        }
        let field = cx.new(|cx| {
            let mut field = Field::new(value.into(), self.tokens.clone(), cx);
            field.secure = secure;
            field.disabled = !enabled;
            field
        });
        let blur = field.update(cx, |field, cx| {
            cx.on_blur(&field.focus, window, |field, _, cx| field.commit(cx))
        });
        let edit_id = id.to_owned();
        let events = cx.subscribe(&field, move |view, _, edit, cx| {
            view.field_event(sheet, edit_id.clone(), edit, cx);
        });
        self.fields.insert(
            id.into(),
            FieldSlot {
                field: field.clone(),
                applied_write: write,
                _events: events,
                _blur: blur,
            },
        );
        field
    }

    fn open_colour(
        &mut self,
        sheet: SheetId,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.colour.as_ref().is_some_and(|(open, _)| open == id) {
            self.colour = None;
            cx.notify();
            return;
        }
        let Some(state) = self.registry.borrow().sheets.get(&sheet).cloned() else {
            return;
        };
        let value = state.borrow().swatches.get(id).cloned().unwrap_or_default();
        let color = Color::parse_draft(&value, "Hex", 1.).unwrap_or(Color([0.5, 0.5, 0.5, 1.]));
        let picker = cx.new(|cx| {
            Picker::new(
                color,
                self.tokens.clone(),
                window,
                colour_picker::portal_sample_source(),
                cx,
            )
        });
        let edit_id = id.to_owned();
        let initial = value.clone();
        let events = cx.subscribe(&picker, move |view, _, edit, cx| {
            let Some(state) = view.registry.borrow().sheets.get(&sheet).cloned() else {
                return;
            };
            match edit {
                colour_picker::Edit::Value(hex) => {
                    state
                        .borrow_mut()
                        .swatches
                        .insert(edit_id.clone(), hex.clone());
                    state.borrow().send(SheetEvent::Action(edit_id.clone()));
                }
                colour_picker::Edit::Finish(commit) => {
                    if !commit {
                        state
                            .borrow_mut()
                            .swatches
                            .insert(edit_id.clone(), initial.clone());
                        state.borrow().send(SheetEvent::Action(edit_id.clone()));
                    }
                    view.colour = None;
                    cx.notify();
                }
                colour_picker::Edit::CancelDrag => {
                    state
                        .borrow_mut()
                        .swatches
                        .insert(edit_id.clone(), initial.clone());
                    state.borrow().send(SheetEvent::Action(edit_id.clone()));
                }
                colour_picker::Edit::Begin | colour_picker::Edit::Sample => {}
            }
        });
        self.colour = Some((
            id.into(),
            ColourSlot {
                picker,
                _events: events,
            },
        ));
        cx.notify();
    }

    fn note_text<'a>(
        &self,
        state: &'a SheetState,
        row_id: &str,
        note: Option<&'a SheetRowNote>,
    ) -> Option<(String, u32, Option<String>)> {
        if let Some((text, rgb)) = state.descriptions.get(row_id) {
            return Some((text.clone(), *rgb, None));
        }
        note.map(|note| {
            let rgb = match note.kind {
                SheetNoteKind::Muted => self.tokens.colors.muted,
                SheetNoteKind::Warning => self.tokens.colors.warning,
                SheetNoteKind::Danger => self.tokens.colors.danger,
            };
            (note.text.clone(), rgb, note.reserve.clone())
        })
    }

    fn row_frame(
        &self,
        id: &str,
        label: &str,
        control: AnyElement,
        note: Option<(String, u32, Option<String>)>,
        layout: SheetLayout,
    ) -> AnyElement {
        let tokens = &self.tokens;
        let row = div()
            .id(format!("sheet-row-{id}"))
            .debug_selector(|| format!("sheet-row-{id}"))
            .flex()
            .items_center()
            .min_h(px(layout.row as f32))
            .gap(px(layout.gap as f32))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(rgb(tokens.colors.secondary))
                    .child(label.to_owned()),
            )
            .child(control);
        if let Some((note, note_rgb, reserve)) = note {
            let lines = reserve
                .as_deref()
                .unwrap_or(&note)
                .len()
                .max(1)
                .div_ceil(72) as f32;
            return div()
                .flex()
                .flex_col()
                .child(row)
                .child(
                    div()
                        .id(format!("sheet-note-{id}"))
                        .debug_selector(|| format!("sheet-note-{id}"))
                        .min_h(px(lines
                            * tokens.typography.body
                            * tokens.typography.dense_leading))
                        .text_size(px(tokens.typography.body))
                        .text_color(rgb(note_rgb))
                        .child(note),
                )
                .into_any_element();
        }
        row.into_any_element()
    }

    fn field_element(field: Entity<Field>, width: f64) -> Div {
        div().w(px(width as f32)).child(field)
    }

    fn popup_control(
        &mut self,
        sheet: SheetId,
        id: &str,
        label: &str,
        items: &[String],
        selected: usize,
        enabled: bool,
        width: f64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = &self.tokens;
        let radius = tokens.radius.md;
        let selected_label = items
            .get(selected)
            .filter(|item| !item.is_empty())
            .cloned()
            .unwrap_or_else(|| "Custom".into());
        let open = self.popup.as_deref() == Some(id);
        let popup_id = id.to_owned();
        let mut control = div()
            .id(format!("sheet-popup-{id}"))
            .debug_selector(|| format!("sheet-popup-{id}"))
            .aria_label(label.to_owned())
            .relative()
            .w(px(width as f32))
            .h(px(tokens.metrics.control))
            .px(px(tokens.space.sm))
            .flex()
            .items_center()
            .justify_between()
            .rounded(px(radius))
            .bg(rgb(tokens.colors.field))
            .text_color(rgb(if enabled {
                tokens.colors.text
            } else {
                tokens.colors.muted
            }))
            .child(selected_label)
            .child("⌄");
        if enabled {
            control = control
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.popup = if view.popup.as_deref() == Some(popup_id.as_str()) {
                        None
                    } else {
                        Some(popup_id.clone())
                    };
                    cx.notify();
                }));
        }
        if open {
            let radius = tokens.radius.lg;
            let inset = tokens.space.xs;
            let menu_id = id.to_owned();
            control = control.child(
                div().absolute().top(relative(1.)).right_0().child(
                    deferred(
                        anchored().snap_to_window().child(
                            div()
                                .id(format!("sheet-popup-menu-{id}"))
                                .role(Role::Menu)
                                .p(px(inset))
                                .rounded(px(radius))
                                .bg(rgb(tokens.colors.floating))
                                .shadow(pm_shell::kit::shadows(tokens, pm_design::Elevation::Menu))
                                .min_w(px(width as f32))
                                .max_h(px(320.))
                                .overflow_y_scroll()
                                .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                                    view.popup = None;
                                    cx.notify();
                                }))
                                .children(items.iter().enumerate().map(|(index, item)| {
                                    if item.is_empty() {
                                        return div()
                                            .h(px(1.))
                                            .mx(px(tokens.space.xs))
                                            .my(px(tokens.space.xs))
                                            .bg(rgb(tokens.colors.separator))
                                            .into_any_element();
                                    }
                                    let row_id = menu_id.clone();
                                    div()
                                        .id(index)
                                        .role(Role::MenuItem)
                                        .px(px(tokens.space.sm))
                                        .h(px(tokens.metrics.menu_row))
                                        .flex()
                                        .items_center()
                                        .rounded(px(tokens.radius.nested(radius, inset)))
                                        .text_color(rgb(if index == selected {
                                            tokens.colors.accent_text
                                        } else {
                                            tokens.colors.text
                                        }))
                                        .child(item.clone())
                                        .cursor_pointer()
                                        .hover_style(|style| style.bg(rgb(tokens.colors.hover)))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            cx.stop_propagation();
                                            view.popup = None;
                                            if let Some(state) =
                                                view.registry.borrow().sheets.get(&sheet).cloned()
                                            {
                                                state
                                                    .borrow_mut()
                                                    .popups
                                                    .insert(row_id.clone(), index);
                                                state
                                                    .borrow()
                                                    .send(SheetEvent::Action(row_id.clone()));
                                            }
                                            cx.notify();
                                        }))
                                        .into_any_element()
                                })),
                        ),
                    )
                    .priority(3),
                ),
            );
        }
        control.into_any_element()
    }

    fn button_element(
        &self,
        sheet: SheetId,
        spec: &crate::seams::sheet::SheetButtonSpec,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let spec = spec.clone();
        let tokens = &self.tokens;
        let action = spec.id.clone();
        let default = spec.default;
        let minimum = if spec.toggle {
            tokens.metrics.control
        } else {
            80.
        };
        div()
            .id(format!("sheet-button-{}", spec.id))
            .debug_selector(|| format!("sheet-button-{}", spec.id))
            .role(Role::Button)
            .aria_label(if spec.label.is_empty() {
                SharedString::from(
                    spec.accessibility_label
                        .clone()
                        .unwrap_or_else(|| spec.id.clone()),
                )
            } else {
                SharedString::from(spec.label.clone())
            })
            .flex()
            .items_center()
            .justify_center()
            .h(px(tokens.metrics.control))
            .min_w(px(minimum))
            .px(px(tokens.space.md))
            .rounded(px(tokens.radius.md))
            .bg(rgb(if default {
                tokens.colors.accent
            } else {
                tokens.colors.fill
            }))
            .text_color(rgb(if !enabled {
                tokens.colors.muted
            } else if default {
                tokens.colors.selected_text
            } else {
                tokens.colors.text
            }))
            .child(if spec.id == "link" {
                if self
                    .active()
                    .and_then(|(_, state)| state.borrow().toggles.get(&spec.id).copied())
                    .unwrap_or(spec.selected)
                {
                    "⇄"
                } else {
                    "⨯"
                }
                .into_any_element()
            } else {
                spec.label.clone().into_any_element()
            })
            .when(enabled, |button| {
                button
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover_style(|style| {
                        style.bg(rgb(if default {
                            tokens.colors.accent
                        } else {
                            tokens.colors.fill_strong
                        }))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        if spec.toggle
                            && let Some(state) = view.registry.borrow().sheets.get(&sheet).cloned()
                        {
                            let mut state = state.borrow_mut();
                            let selected = !state
                                .toggles
                                .get(&spec.id)
                                .copied()
                                .unwrap_or(spec.selected);
                            state.toggles.insert(spec.id.clone(), selected);
                        }
                        Self::send_action(&view.registry, sheet, &action);
                        cx.notify();
                    }))
            })
    }

    #[cfg(test)]
    fn probe(&self, id: &str) -> impl IntoElement {
        let probes = self.probes.clone();
        let id = id.to_owned();
        canvas(
            move |_, _, _| (),
            move |bounds, _, _, _| {
                probes.borrow_mut().push((id.clone(), bounds));
            },
        )
        .absolute()
        .inset_0()
    }

    fn render_rows(
        &mut self,
        sheet: SheetId,
        state: &SheetState,
        layout: SheetLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        for row in &state.blueprint.rows {
            match row {
                SheetRowSpec::Text(row) => {
                    let value = state.text.get(&row.id).cloned().unwrap_or_default();
                    let enabled = state.enabled.get(&row.id).copied().unwrap_or(row.enabled);
                    let field = self.ensure_field(
                        sheet,
                        &row.id,
                        &value,
                        row.secure,
                        enabled,
                        state.writes.get(&row.id).copied().unwrap_or(0),
                        window,
                        cx,
                    );
                    let note = self.note_text(state, &row.id, row.note.as_ref());
                    rows.push(
                        div()
                            .relative()
                            .child(self.row_frame(
                                &row.id,
                                &row.label,
                                Self::field_element(field, layout.text_width()).into_any_element(),
                                note,
                                layout,
                            ))
                            .into_any_element(),
                    );
                }
                SheetRowSpec::Number(row) => {
                    let value = state.text.get(&row.id).cloned().unwrap_or_default();
                    let enabled = state.enabled.get(&row.id).copied().unwrap_or(row.enabled);
                    let field = self.ensure_field(
                        sheet,
                        &row.id,
                        &value,
                        false,
                        enabled,
                        state.writes.get(&row.id).copied().unwrap_or(0),
                        window,
                        cx,
                    );
                    let tokens = &self.tokens;
                    let control = div()
                        .flex()
                        .items_center()
                        .gap(px(tokens.space.xs))
                        .child(Self::field_element(field, layout.number_width()))
                        .child(
                            div()
                                .w(px((layout.value_column - layout.number_width()) as f32))
                                .text_color(rgb(tokens.colors.muted))
                                .child(row.unit.clone()),
                        )
                        .into_any_element();
                    let note = self.note_text(state, &row.id, row.note.as_ref());
                    rows.push(
                        self.row_frame(&row.id, &row.label, control, note, layout)
                            .into_any_element(),
                    );
                }
                SheetRowSpec::Pair(row) => {
                    let (space, muted, control_width) = {
                        let tokens = &self.tokens;
                        (tokens.space.xs, tokens.colors.muted, tokens.metrics.control)
                    };
                    let first_value = state.text.get(&row.first.id).cloned().unwrap_or_default();
                    let second_value = state.text.get(&row.second.id).cloned().unwrap_or_default();
                    let enabled = state
                        .enabled
                        .get(&row.first.id)
                        .copied()
                        .unwrap_or(row.enabled);
                    let first = self.ensure_field(
                        sheet,
                        &row.first.id,
                        &first_value,
                        false,
                        enabled,
                        state.writes.get(&row.first.id).copied().unwrap_or(0),
                        window,
                        cx,
                    );
                    let second = self.ensure_field(
                        sheet,
                        &row.second.id,
                        &second_value,
                        false,
                        enabled,
                        state.writes.get(&row.second.id).copied().unwrap_or(0),
                        window,
                        cx,
                    );
                    let mut pair = div()
                        .flex()
                        .items_center()
                        .gap(px(space))
                        .child(Self::field_element(first, layout.number_width()))
                        .child(div().text_color(rgb(muted)).child("×"))
                        .child(Self::field_element(second, layout.number_width()));
                    if let Some(button) = &row.trailing_button {
                        let enabled = state
                            .enabled
                            .get(&button.id)
                            .copied()
                            .unwrap_or(button.enabled);
                        pair = pair.child(
                            div()
                                .w(px(control_width))
                                .flex()
                                .justify_center()
                                .child(self.button_element(sheet, button, enabled, cx)),
                        );
                    } else if !row.unit.is_empty() {
                        pair = pair.child(div().text_color(rgb(muted)).child(row.unit.clone()));
                    }
                    let note = self.note_text(state, &row.first.id, row.note.as_ref());
                    rows.push(
                        self.row_frame(
                            &row.first.id,
                            &row.label,
                            pair.into_any_element(),
                            note,
                            layout,
                        )
                        .into_any_element(),
                    );
                }
                SheetRowSpec::Popup(row) => {
                    let selected = state.popups.get(&row.id).copied().unwrap_or(row.selected);
                    let enabled = state.enabled.get(&row.id).copied().unwrap_or(row.enabled);
                    let control = self.popup_control(
                        sheet,
                        &row.id,
                        &row.label,
                        &row.items,
                        selected,
                        enabled,
                        layout.text_width(),
                        cx,
                    );
                    let note = self.note_text(state, &row.id, row.note.as_ref());
                    rows.push(
                        self.row_frame(&row.id, &row.label, control, note, layout)
                            .into_any_element(),
                    );
                }
                SheetRowSpec::Swatch(row) => {
                    let tokens = &self.tokens;
                    let value = state
                        .swatches
                        .get(&row.id)
                        .cloned()
                        .unwrap_or_else(|| row.value.clone());
                    let enabled = state.enabled.get(&row.id).copied().unwrap_or(row.enabled);
                    let colour =
                        Color::parse_draft(&value, "Hex", 1.).unwrap_or(Color([0., 0., 0., 1.]));
                    let [hue, saturation, lightness] = colour.hsl();
                    let alpha = colour.0[3];
                    let swatch_id = row.id.clone();
                    let mut control = div()
                        .id(format!("sheet-swatch-{}", row.id))
                        .debug_selector(|| format!("sheet-swatch-{}", row.id))
                        .role(Role::Button)
                        .aria_label(row.label.clone())
                        .relative()
                        .w(px((2. * layout.field) as f32))
                        .h(px((layout.field + layout.gap / 2.) as f32))
                        .rounded(px(tokens.radius.sm))
                        .border_1()
                        .border_color(rgb(tokens.colors.hairline))
                        .bg(hsla(hue / 360., saturation, lightness, alpha))
                        .when(enabled, |swatch| {
                            swatch.cursor_pointer().on_click(cx.listener(
                                move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.open_colour(sheet, &swatch_id, window, cx);
                                },
                            ))
                        });
                    if self
                        .colour
                        .as_ref()
                        .is_some_and(|(open, _)| open == &row.id)
                        && let Some((_, slot)) = &self.colour
                    {
                        control = control.child(
                            div().absolute().top(relative(1.)).right_0().child(
                                deferred(anchored().snap_to_window().child(slot.picker.clone()))
                                    .priority(4),
                            ),
                        );
                    }
                    let note = self.note_text(state, &row.id, row.note.as_ref());
                    rows.push(
                        self.row_frame(
                            &row.id,
                            &row.label,
                            control.into_any_element(),
                            note,
                            layout,
                        )
                        .into_any_element(),
                    );
                }
                SheetRowSpec::Editor(_) | SheetRowSpec::Button(_) => {}
            }
        }
        rows
    }
}

trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
impl<T> Pipe for T {}

impl Render for SheetPresenter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((sheet, state)) = self.active() else {
            self.fields.clear();
            self.popup = None;
            self.colour = None;
            return div().into_any_element();
        };
        let state = state.borrow().clone();
        let layout = SheetLayout::resolve(&self.tokens, state.blueprint.wide);
        let tokens = self.tokens.clone();
        let tokens = &tokens;
        let width = layout.width as f32;
        let outer_radius = tokens.radius.xl;
        let card_inset = tokens.space.xs;
        let card_radius = tokens.radius.nested(outer_radius, card_inset);
        let rows = self
            .render_rows(sheet, &state, layout, window, cx)
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                if index == 0 {
                    row
                } else {
                    div()
                        .border_t_1()
                        .border_color(rgb(tokens.colors.separator))
                        .child(row)
                        .into_any_element()
                }
            })
            .collect::<Vec<_>>();
        if !state.first_focused
            && let Some(first) = state.first.as_ref()
            && let Some(slot) = self.fields.get(first)
        {
            let focus = slot.field.read(cx).focus.clone();
            window.focus(&focus, cx);
            if let Some(active) = self.registry.borrow().sheets.get(&sheet).cloned() {
                active.borrow_mut().first_focused = true;
            }
        }
        let footer_buttons = state
            .blueprint
            .footer
            .iter()
            .filter_map(|id| state.blueprint.button(id))
            .map(|button| {
                let enabled = state
                    .enabled
                    .get(&button.id)
                    .copied()
                    .unwrap_or(button.enabled);
                self.button_element(sheet, button, enabled, cx)
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let footer_note = state
            .blueprint
            .footer
            .iter()
            .find_map(|id| state.descriptions.get(id))
            .cloned();
        let key_actions = state.key_actions();
        let registry = self.registry.clone();
        div()
            .id("linux-modal-layer")
            .size_full()
            .occlude()
            .bg(hsla(0., 0., 0., 0.28))
            .flex()
            .justify_center()
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .child(
                div()
                    .id("linux-sheet")
                    .debug_selector(|| "linux-sheet".into())
                    .role(Role::Dialog)
                    .aria_label(state.blueprint.title.clone())
                    .mt(px(tokens.space.xl * 2.))
                    .w(px(width))
                    .p(px(layout.inset as f32))
                    .rounded(px(outer_radius))
                    .bg(rgb(tokens.colors.panel_secondary))
                    .text_color(rgb(tokens.colors.text))
                    .text_size(px(tokens.typography.body))
                    .shadow(pm_shell::kit::shadows(tokens, pm_design::Elevation::Menu))
                    .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
                    .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
                        let command = match event.keystroke.key.as_str() {
                            "enter" => Some(SheetKeyCommand::Submit),
                            "escape" => Some(SheetKeyCommand::Cancel),
                            _ => None,
                        };
                        if let Some(command) = command
                            && let Some(action) = sheet_key_action(key_actions.as_ref(), command)
                        {
                            cx.stop_propagation();
                            Self::send_key_action(&registry, sheet, action);
                        }
                        let _ = view;
                    }))
                    .child(
                        div()
                            .ml(px(layout.pad as f32))
                            .text_size(px(tokens.typography.heading))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(state.blueprint.title.clone()),
                    )
                    .child(
                        div()
                            .mt(px(tokens.space.sm))
                            .flex()
                            .flex_col()
                            .rounded(px(card_radius))
                            .bg(rgb(tokens.colors.fill))
                            .p(px(layout.pad as f32))
                            .children(rows),
                    )
                    .when_some(footer_note, |sheet, (text, rgb)| {
                        sheet.child(
                            div()
                                .mt(px(tokens.space.xs))
                                .text_size(px(tokens.typography.body))
                                .text_color(gpui::rgb(rgb))
                                .child(text),
                        )
                    })
                    .child(
                        div()
                            .mt(px(tokens.space.md))
                            .flex()
                            .justify_end()
                            .gap(px(tokens.space.sm))
                            .children(footer_buttons),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{EmbeddedModalHost, LinuxSheetHost, SheetPresenter};
    use crate::seams::modal::{ModalHost, ModalPlacement};
    use crate::seams::sheet::{SheetError, SheetHost, SheetKeyCommand, sheet_key_action};
    use crate::seams::window::WindowRef;
    use crate::surfaces::new_project::{self, default_format};
    use gpui::{
        AppContext as _, Bounds, Context, Entity, EntityInputHandler, IntoElement, ParentElement,
        Pixels, Render, Styled, VisualTestContext, Window, div, px, size,
    };

    struct Root {
        presenter: Entity<SheetPresenter>,
    }
    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.presenter.clone())
        }
    }

    fn repaint(vcx: &mut VisualTestContext) {
        vcx.run_until_parked();
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
    }

    fn bounds(vcx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
        vcx.debug_bounds(id)
            .unwrap_or_else(|| panic!("{id} was not painted"))
    }

    #[gpui::test]
    fn the_embedded_modal_host_tracks_owner_active_modals(cx: &mut gpui::TestAppContext) {
        let owner = WindowRef::new(11);
        let other = WindowRef::new(12);
        let registry = std::rc::Rc::new(std::cell::RefCell::new(super::SheetRegistry::default()));
        let mut host = EmbeddedModalHost::new(registry);
        let modal = host.reserve(ModalPlacement::Sheet(owner.clone()));
        assert_eq!(host.active(&owner), None);
        cx.update(|cx| {
            host.present(modal, div().into_any_element(), cx);
        });
        assert_eq!(host.active(&owner), Some(modal));
        assert_eq!(host.active(&other), None);
        cx.update(|cx| {
            host.update(modal, div().into_any_element(), cx);
        });
        assert_eq!(host.active(&owner), Some(modal));
        cx.update(|cx| host.dismiss(modal, cx));
        assert_eq!(host.active(&owner), None);
    }

    #[gpui::test]
    fn the_linux_sheet_host_guards_owners_and_unsupported_rows(cx: &mut gpui::TestAppContext) {
        let form = new_project::NewProjectForm::new("owner".into(), None, &default_format(), &[]);
        let blueprint = new_project::blueprint(&form);
        cx.update(|cx| {
            let mut host = LinuxSheetHost::new(pm_shell::scale().clone(), cx);
            let owner = WindowRef::new(17);
            let open = host
                .open_blueprint(&owner, blueprint.clone(), Some("name"))
                .unwrap();
            assert!(matches!(
                host.open_blueprint(&owner, blueprint.clone(), Some("name")),
                Err(SheetError::OwnerBusy)
            ));
            let keys = host.state(open.id).unwrap().borrow().key_actions().unwrap();
            assert_eq!(
                sheet_key_action(Some(&keys), SheetKeyCommand::Submit),
                Some("create")
            );
            assert_eq!(
                sheet_key_action(Some(&keys), SheetKeyCommand::Cancel),
                Some("cancel")
            );
            host.close(open.id);
            let mut unsupported = blueprint;
            unsupported.rows.insert(
                0,
                crate::seams::sheet::SheetRowSpec::Editor(crate::seams::sheet::SheetEditorRow {
                    id: "editor".into(),
                    label: "Editor".into(),
                    value: String::new(),
                    lines: 3,
                    edit: crate::seams::sheet::EditPolicy::CONTINUOUS,
                    note: None,
                }),
            );
            assert!(matches!(
                host.open_blueprint(&owner, unsupported, None),
                Err(SheetError::UnsupportedRow("editor"))
            ));
        });
    }

    #[gpui::test]
    fn input_repaints_do_not_consume_an_end_editing_commit(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let form = new_project::NewProjectForm::new("owner".into(), None, &default_format(), &[]);
        let (host, events) = cx.update(|cx| {
            let mut host = LinuxSheetHost::new(pm_shell::scale().clone(), cx);
            let open = host
                .open_blueprint(
                    &WindowRef::new(19),
                    new_project::blueprint(&form),
                    Some("name"),
                )
                .unwrap();
            let events = open.events.clone();
            (host, events)
        });
        let presenter = host.presenter();
        let (_root, vcx) = cx.add_window_view(move |_, _| Root { presenter });
        let mut vcx = vcx.clone();
        vcx.simulate_resize(size(px(800.), px(640.)));
        repaint(&mut vcx);
        let field = host.presenter().read_with(&vcx, |presenter, _| {
            presenter.fields.get("width").unwrap().field.clone()
        });
        vcx.update(|window, cx| {
            field.update(cx, |field, cx| {
                field.replace_text_in_range(Some(0..4), "960", window, cx);
            });
        });
        repaint(&mut vcx);
        assert_eq!(host.text(open_sheet_id(&host), "width"), "960");
        vcx.update(|_, cx| {
            field.update(cx, |field, cx| field.commit(cx));
        });
        vcx.run_until_parked();
        assert!(matches!(
            events.try_recv(),
            Ok(crate::seams::sheet::SheetEvent::Committed { id, value })
                if id == "width" && value == "960"
        ));
    }

    fn open_sheet_id(host: &LinuxSheetHost) -> crate::seams::sheet::SheetId {
        *host.registry.borrow().sheets.keys().next().unwrap()
    }

    #[gpui::test]
    fn new_project_rows_notes_and_footer_layout_are_present(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let mut form =
            new_project::NewProjectForm::new("owner".into(), None, &default_format(), &[]);
        form.width = "1".into();
        let blueprint = new_project::blueprint(&form);
        let presenter = cx.update(|cx| {
            let mut host = LinuxSheetHost::new(pm_shell::scale().clone(), cx);
            host.open_blueprint(&WindowRef::new(7), blueprint, Some("name"))
                .expect("new project rows are supported");
            host.presenter()
        });
        let probe = presenter.clone();
        let (_root, vcx) = cx.add_window_view(move |_, _| Root { presenter });
        let mut vcx = vcx.clone();
        vcx.update(|window, _| window.activate());
        vcx.simulate_resize(size(px(800.), px(640.)));
        repaint(&mut vcx);
        assert!(probe.read_with(&vcx, |presenter, _| presenter.active().is_some()));
        assert!(vcx.update(|window, cx| {
            probe
                .read(cx)
                .fields
                .get("name")
                .unwrap()
                .field
                .read(cx)
                .focus
                .is_focused(window)
        }));

        for id in [
            "linux-sheet",
            "sheet-row-name",
            "sheet-popup-resolution",
            "sheet-row-width",
            "sheet-button-link",
            "sheet-row-fps",
            "sheet-row-duration",
            "sheet-swatch-background",
            "sheet-button-cancel",
            "sheet-button-create",
        ] {
            bounds(&mut vcx, id);
        }
        let note = bounds(&mut vcx, "sheet-note-width");
        assert!(
            note.size.height >= px(pm_shell::scale().typography.body),
            "validation notes reserve their own vertical space: {note:?}"
        );
        let cancel = bounds(&mut vcx, "sheet-button-cancel");
        let create = bounds(&mut vcx, "sheet-button-create");
        assert!(
            cancel.origin.x < create.origin.x,
            "footer order is Cancel then Create: {cancel:?} {create:?}"
        );
        assert!(
            (f32::from(cancel.origin.y) - f32::from(create.origin.y)).abs() < 1.,
            "footer buttons share a row: {cancel:?} {create:?}"
        );
        let name = bounds(&mut vcx, "sheet-row-name");
        let width = bounds(&mut vcx, "sheet-row-width");
        let fps = bounds(&mut vcx, "sheet-row-fps");
        let duration = bounds(&mut vcx, "sheet-row-duration");
        assert!(name.origin.y < width.origin.y);
        assert!(width.origin.y < fps.origin.y);
        assert!(fps.origin.y < duration.origin.y);
    }
}
