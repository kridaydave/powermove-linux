//! Portable sheet contract: stable row keys, typed editing events and the
//! host operations every platform presenter implements. Platform renderers own
//! controls; product code sees only ids and values.

use crate::seams::window::WindowRef;
use crate::surfaces::dialog_model::{NativePiece, Surface};

pub use crate::surfaces::dialog_model::EditPolicy;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SheetEvent {
    Action(String),
    /// Continuous edit; valid for controls whose spec says they stream changes.
    Changed {
        id: String,
        value: String,
    },
    /// End-of-editing commit. Size fields on macOS use this path.
    Committed {
        id: String,
        value: String,
    },
    Cancelled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SheetId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetKeyCommand {
    Submit,
    Cancel,
}

/// Translates a focused editor key command through a sheet's configured
/// default/cancel action ids. `None` is the contract opt-out: the platform
/// editor keeps its ordinary key behavior.
pub fn sheet_key_action<'a>(
    keys: Option<&'a (String, String)>,
    command: SheetKeyCommand,
) -> Option<&'a str> {
    let (submit, cancel) = keys?;
    Some(match command {
        SheetKeyCommand::Submit => submit,
        SheetKeyCommand::Cancel => cancel,
    })
}

pub struct OpenSheetHandle {
    pub id: SheetId,
    pub events: async_channel::Receiver<SheetEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SheetError {
    OwnerUnavailable,
    OwnerBusy,
    MissingButton(String),
    DuplicateKey(String),
    UnsupportedRow(&'static str),
}
impl std::fmt::Display for SheetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OwnerUnavailable => write!(f, "the sheet owner is unavailable"),
            Self::OwnerBusy => write!(f, "the owner already has a sheet"),
            Self::MissingButton(id) => write!(f, "sheet footer names undefined button `{id}`"),
            Self::DuplicateKey(id) => write!(f, "sheet row key `{id}` is duplicated"),
            Self::UnsupportedRow(row) => write!(f, "sheet row kind is unsupported: {row}"),
        }
    }
}
impl std::error::Error for SheetError {}

pub trait SheetHost {
    fn open_surface(
        &mut self,
        owner: &WindowRef,
        surface: Surface,
        first: Option<&str>,
    ) -> Result<OpenSheetHandle, SheetError>;

    /// Bespoke sheets lower to the same portable row model rather than
    /// constructing platform controls in product code.
    fn open_blueprint(
        &mut self,
        owner: &WindowRef,
        sheet: SheetBlueprint,
        first: Option<&str>,
    ) -> Result<OpenSheetHandle, SheetError>;

    fn text(&self, sheet: SheetId, id: &str) -> String;
    fn popup(&self, sheet: SheetId, id: &str) -> Option<usize>;
    fn select(&mut self, sheet: SheetId, id: &str, index: usize);
    /// A radio/checkbox row's current state.
    fn choice(&self, sheet: SheetId, id: &str) -> bool;
    fn set_choice(&mut self, sheet: SheetId, id: &str, selected: bool);
    fn set_text(&mut self, sheet: SheetId, id: &str, value: &str);
    fn enable(&mut self, sheet: SheetId, id: &str, enabled: bool);
    fn describe(&mut self, sheet: SheetId, id: &str, text: &str, rgb: u32);
    fn mark(&mut self, sheet: SheetId, id: &str, utf16_offset: Option<usize>, rgb: u32);
    fn changed_colour(&self, sheet: SheetId, id: &str) -> Option<String>;
    fn close(&mut self, sheet: SheetId);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SheetNoteKind {
    Muted,
    Warning,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetRowNote {
    pub text: String,
    /// Longest text the row reserves height for while the sheet is open.
    pub reserve: Option<String>,
    pub kind: SheetNoteKind,
}
impl SheetRowNote {
    pub fn muted(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            reserve: None,
            kind: SheetNoteKind::Muted,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetTextRow {
    pub id: String,
    pub label: String,
    pub value: String,
    pub secure: bool,
    pub enabled: bool,
    pub edit: EditPolicy,
    pub note: Option<SheetRowNote>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetNumberRow {
    pub id: String,
    pub label: String,
    pub value: String,
    pub unit: String,
    pub enabled: bool,
    pub edit: EditPolicy,
    pub note: Option<SheetRowNote>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetPairField {
    pub id: String,
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetButtonSpec {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub default: bool,
    pub cancel: bool,
    /// Optional platform symbol name for a trailing/icon button.
    pub image: Option<String>,
    pub accessibility_label: Option<String>,
    pub tooltip: Option<String>,
    /// A push-on/push-off row button (the aspect link), and its current state.
    pub toggle: bool,
    pub selected: bool,
}
impl SheetButtonSpec {
    pub fn action(id: &str, label: &str, default: bool, cancel: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            enabled: true,
            default,
            cancel,
            image: None,
            accessibility_label: None,
            tooltip: None,
            toggle: false,
            selected: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetPairRow {
    pub label: String,
    pub first: SheetPairField,
    pub second: SheetPairField,
    pub unit: String,
    pub enabled: bool,
    pub edit: EditPolicy,
    /// A small control in the pair row's unit column (the aspect link).
    pub trailing_button: Option<SheetButtonSpec>,
    pub note: Option<SheetRowNote>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetEditorRow {
    pub id: String,
    pub label: String,
    pub value: String,
    pub lines: usize,
    pub edit: EditPolicy,
    pub note: Option<SheetRowNote>,
    pub help: Option<SheetRowNote>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetPopupRow {
    pub id: String,
    pub label: String,
    pub items: Vec<String>,
    pub selected: usize,
    pub enabled: bool,
    pub note: Option<SheetRowNote>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetSwatchRow {
    pub id: String,
    pub label: String,
    pub value: String,
    pub enabled: bool,
    pub note: Option<SheetRowNote>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetChoiceStyle {
    Radio,
    Checkbox,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetChoiceRow {
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub enabled: bool,
    pub style: SheetChoiceStyle,
    pub note: Option<SheetRowNote>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetHeadingRow {
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SheetRowSpec {
    Text(SheetTextRow),
    Number(SheetNumberRow),
    Pair(SheetPairRow),
    Editor(SheetEditorRow),
    Popup(SheetPopupRow),
    Swatch(SheetSwatchRow),
    Choice(SheetChoiceRow),
    Heading(SheetHeadingRow),
    /// Declares a button. Footer buttons are declared here and referenced by
    /// `SheetBlueprint::footer`; they are not separate content rows.
    Button(SheetButtonSpec),
}
impl SheetRowSpec {
    /// Stable control keys this row contributes, in row order.
    pub fn keys(&self) -> Vec<&str> {
        match self {
            Self::Text(row) => vec![row.id.as_str()],
            Self::Number(row) => vec![row.id.as_str()],
            Self::Pair(row) => {
                let mut keys = vec![row.first.id.as_str(), row.second.id.as_str()];
                if let Some(button) = &row.trailing_button {
                    keys.push(button.id.as_str());
                }
                keys
            }
            Self::Editor(row) => vec![row.id.as_str()],
            Self::Popup(row) => vec![row.id.as_str()],
            Self::Swatch(row) => vec![row.id.as_str()],
            Self::Choice(row) => vec![row.id.as_str()],
            Self::Heading(_) => vec![],
            Self::Button(button) => vec![button.id.as_str()],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetBlueprint {
    pub title: String,
    /// Explanatory context under the title, when the source surface has one.
    pub line: Option<String>,
    /// A sheet-wide warning under its rows.
    pub warning: Option<String>,
    pub wide: bool,
    pub rows: Vec<SheetRowSpec>,
    /// Stable button ids in display order.
    pub footer: Vec<String>,
    pub footer_leading: Option<String>,
    /// Whether Return/Escape in a focused text editor dispatch the default and
    /// cancel buttons declared in `rows`.
    pub sheet_keys: bool,
}
impl SheetBlueprint {
    pub fn row_keys(&self) -> Vec<&str> {
        self.rows.iter().flat_map(SheetRowSpec::keys).collect()
    }
    pub fn button(&self, id: &str) -> Option<&SheetButtonSpec> {
        self.rows.iter().find_map(|row| match row {
            SheetRowSpec::Button(button) if button.id == id => Some(button),
            _ => None,
        })
    }
    /// Stable keys must be unique, and every footer reference must name a
    /// declared button. Hosts validate before allocating platform controls.
    pub fn validate(&self) -> Result<(), SheetError> {
        let mut keys = std::collections::BTreeSet::new();
        for key in self.row_keys() {
            if !keys.insert(key.to_owned()) {
                return Err(SheetError::DuplicateKey(key.into()));
            }
        }
        for id in self.footer.iter().chain(&self.footer_leading) {
            if self.button(id).is_none() {
                return Err(SheetError::MissingButton(id.clone()));
            }
        }
        Ok(())
    }
}

/// Lowers the older portable `Surface` form description to the row blueprint
/// both platform sheet hosts present. This is a mechanical control mapping:
/// grouped fields gain heading rows, two-value number fields stay one pair,
/// choice controls keep their radio/checkbox semantics, and footer buttons keep
/// their authored order.
pub fn surface_blueprint(surface: &Surface) -> SheetBlueprint {
    fn note(field: &crate::surfaces::dialog_model::Field) -> Option<SheetRowNote> {
        if let Some(error) = field.error {
            return Some(SheetRowNote {
                text: error.into(),
                reserve: Some(error.into()),
                kind: SheetNoteKind::Danger,
            });
        }
        field.description.as_ref().map(|text| SheetRowNote {
            text: text.clone(),
            reserve: Some(if field.id == "duration" {
                crate::dialogs::cut_many(99)
            } else {
                text.clone()
            }),
            kind: if field.warning {
                SheetNoteKind::Warning
            } else {
                SheetNoteKind::Muted
            },
        })
    }

    let mut rows = Vec::new();
    for field in &surface.fields {
        if let Some(group) = surface
            .groups
            .iter()
            .find(|group| group.fields.first() == Some(&field.id.as_str()))
        {
            rows.push(SheetRowSpec::Heading(SheetHeadingRow {
                title: group.title.into(),
            }));
        }
        let note = note(field);
        let row = match field.piece {
            NativePiece::NumberField if field.values.len() == 2 => {
                SheetRowSpec::Pair(SheetPairRow {
                    label: field.label.clone(),
                    first: SheetPairField {
                        id: format!("{}.0", field.id),
                        label: "Width".into(),
                        value: field.values[0].clone(),
                    },
                    second: SheetPairField {
                        id: format!("{}.1", field.id),
                        label: "Height".into(),
                        value: field.values[1].clone(),
                    },
                    unit: field.unit.clone(),
                    enabled: field.enabled,
                    edit: field.edit_policy,
                    trailing_button: None,
                    note,
                })
            }
            NativePiece::NumberField => SheetRowSpec::Number(SheetNumberRow {
                id: field.id.clone(),
                label: field.label.clone(),
                value: field.values.first().cloned().unwrap_or_default(),
                unit: field.unit.clone(),
                enabled: field.enabled,
                edit: field.edit_policy,
                note,
            }),
            NativePiece::ColourWell => SheetRowSpec::Swatch(SheetSwatchRow {
                id: field.id.clone(),
                label: field.label.clone(),
                value: field.values.first().cloned().unwrap_or_default(),
                enabled: field.enabled,
                note,
            }),
            NativePiece::PopUpButton => SheetRowSpec::Popup(SheetPopupRow {
                id: field.id.clone(),
                label: field.label.clone(),
                items: field.values.clone(),
                selected: field.selected,
                enabled: field.enabled,
                note,
            }),
            NativePiece::Checkbox | NativePiece::Radio => SheetRowSpec::Choice(SheetChoiceRow {
                id: field.id.clone(),
                label: field.label.clone(),
                selected: field.values.first().is_some_and(|value| value == "true"),
                enabled: field.enabled,
                style: if field.piece == NativePiece::Radio {
                    SheetChoiceStyle::Radio
                } else {
                    SheetChoiceStyle::Checkbox
                },
                note,
            }),
            _ if surface.expression_editor => SheetRowSpec::Editor(SheetEditorRow {
                id: field.id.clone(),
                label: field.label.clone(),
                value: field.values.first().cloned().unwrap_or_default(),
                lines: 7,
                edit: field.edit_policy,
                note,
                help: None,
            }),
            _ => SheetRowSpec::Text(SheetTextRow {
                id: field.id.clone(),
                label: field.label.clone(),
                value: field.values.first().cloned().unwrap_or_default(),
                secure: field.secure,
                enabled: field.enabled,
                edit: field.edit_policy,
                note,
            }),
        };
        rows.push(row);
    }
    let mut footer = Vec::new();
    for button in &surface.buttons {
        rows.push(SheetRowSpec::Button(SheetButtonSpec {
            id: button.id.into(),
            label: button.label.into(),
            enabled: button.enabled,
            default: button.default,
            cancel: button.label == "Cancel",
            image: None,
            accessibility_label: None,
            tooltip: None,
            toggle: false,
            selected: false,
        }));
        footer.push(button.id.into());
    }
    SheetBlueprint {
        title: surface.title.clone(),
        line: surface.line.clone(),
        warning: surface.warning.clone(),
        wide: surface.expression_editor || surface.width_token == "metrics.sheet_width_wide",
        rows,
        footer,
        footer_leading: None,
        sheet_keys: surface.sheet_keys,
    }
}

/// Stateful event adaptation for a native presenter. AppKit can report an
/// end-of-edit commit both as the editable control's action and as its
/// end-editing delegate notification. The contract emits one `Committed` for
/// that edit whichever ordering the platform uses, while continuous changes
/// stay separate `Changed` events. Beginning or changing text rearms the
/// deduplication.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SheetEventAdapter {
    pending_commit: Option<(String, String)>,
}
impl SheetEventAdapter {
    pub fn begin_edit(&mut self) {
        self.pending_commit = None;
    }
    pub fn changed(&mut self, id: &str, value: String, edit: EditPolicy) -> Option<SheetEvent> {
        self.pending_commit = None;
        streamed_change(id, value, edit)
    }
    pub fn committed(&mut self, id: &str, value: String) -> Option<SheetEvent> {
        let key = (id.to_owned(), value.clone());
        if self.pending_commit.as_ref() == Some(&key) {
            return None;
        }
        self.pending_commit = Some(key);
        Some(committed_edit(id, value))
    }
    pub fn action(&mut self, id: &str, value: String, editable: bool) -> Option<SheetEvent> {
        if editable {
            self.committed(id, value)
        } else {
            control_action(id, false)
        }
    }
}

/// Adapter translation: a control notification is a continuous event only when
/// that control's spec streams changes. The platform-native legacy stream is a
/// separate concern and is not part of this contract.
pub fn streamed_change(id: &str, value: String, edit: EditPolicy) -> Option<SheetEvent> {
    edit.continuous.then_some(SheetEvent::Changed {
        id: id.into(),
        value,
    })
}

/// Adapter translation: the end of an edit is a commit for every editable
/// control, whether or not it also streamed continuous changes.
pub fn committed_edit(id: &str, value: String) -> SheetEvent {
    SheetEvent::Committed {
        id: id.into(),
        value,
    }
}

/// Adapter translation: editable controls use `Committed`; buttons, pop-ups,
/// switches and colour wells use `Action`.
pub fn control_action(id: &str, editable: bool) -> Option<SheetEvent> {
    (!editable).then_some(SheetEvent::Action(id.into()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SizeEditDecision {
    None,
    /// Take both visible fields as a pair (an unlocked size, or submit reading
    /// exactly what is visible even while the aspect link is on).
    AcceptPair {
        width: String,
        height: String,
    },
    /// End editing one linked dimension: the form may rebalance the other.
    Rebalance {
        width: bool,
        draft: String,
    },
}

/// The New Project size fields' platform-independent event policy. Continuous
/// edits never rebalance a linked aspect. End-of-edit commits name one edited
/// side; unlocked edits are accepted as a pair; submit still reads the visible
/// pair. `submit_action` is supplied by the caller rather than hard-coding the
/// sheet's action id into the seam.
pub fn size_edit_decision(
    event: &SheetEvent,
    linked: bool,
    width_text: &str,
    height_text: &str,
    form_width: &str,
    form_height: &str,
    submit_action: &str,
) -> SizeEditDecision {
    if let SheetEvent::Committed { id, value } = event {
        let width = match id.as_str() {
            "width" => Some(true),
            "height" => Some(false),
            _ => None,
        };
        if let Some(width) = width.filter(|_| linked) {
            let current = if width { form_width } else { form_height };
            return if value != current {
                SizeEditDecision::Rebalance {
                    width,
                    draft: value.clone(),
                }
            } else {
                SizeEditDecision::None
            };
        }
    }
    let submit = matches!(event, SheetEvent::Action(action) if action == submit_action);
    if (!linked || submit) && (width_text != form_width || height_text != form_height) {
        return SizeEditDecision::AcceptPair {
            width: width_text.into(),
            height: height_text.into(),
        };
    }
    SizeEditDecision::None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(id: &str) -> SheetTextRow {
        SheetTextRow {
            id: id.into(),
            label: "Text".into(),
            value: "value".into(),
            secure: false,
            enabled: true,
            edit: EditPolicy::CONTINUOUS,
            note: Some(SheetRowNote::muted("note")),
        }
    }
    fn button(id: &str, label: &str) -> SheetButtonSpec {
        SheetButtonSpec::action(id, label, id == "create", id == "cancel")
    }
    fn blueprint() -> SheetBlueprint {
        SheetBlueprint {
            title: "New Project".into(),
            line: None,
            warning: None,
            wide: false,
            rows: vec![
                SheetRowSpec::Text(text("name")),
                SheetRowSpec::Number(SheetNumberRow {
                    id: "fps".into(),
                    label: "Frame Rate".into(),
                    value: "30".into(),
                    unit: "fps".into(),
                    enabled: true,
                    edit: EditPolicy::CONTINUOUS,
                    note: None,
                }),
                SheetRowSpec::Pair(SheetPairRow {
                    label: "Size".into(),
                    first: SheetPairField {
                        id: "width".into(),
                        label: "Width".into(),
                        value: "1920".into(),
                    },
                    second: SheetPairField {
                        id: "height".into(),
                        label: "Height".into(),
                        value: "1080".into(),
                    },
                    unit: String::new(),
                    enabled: true,
                    edit: EditPolicy::END_EDITING,
                    trailing_button: Some(SheetButtonSpec {
                        toggle: true,
                        selected: true,
                        ..button("link", "")
                    }),
                    note: None,
                }),
                SheetRowSpec::Editor(SheetEditorRow {
                    id: "expression".into(),
                    label: "Expression".into(),
                    value: "wiggle(1)".into(),
                    lines: 7,
                    edit: EditPolicy::CONTINUOUS,
                    note: None,
                    help: None,
                }),
                SheetRowSpec::Popup(SheetPopupRow {
                    id: "resolution".into(),
                    label: "Resolution".into(),
                    items: vec!["HD".into(), "Custom".into()],
                    selected: 0,
                    enabled: true,
                    note: None,
                }),
                SheetRowSpec::Swatch(SheetSwatchRow {
                    id: "background".into(),
                    label: "Background".into(),
                    value: "#000000".into(),
                    enabled: true,
                    note: None,
                }),
                SheetRowSpec::Button(button("cancel", "Cancel")),
                SheetRowSpec::Button(button("create", "Create")),
            ],
            footer: vec!["cancel".into(), "create".into()],
            footer_leading: None,
            sheet_keys: false,
        }
    }

    #[test]
    fn blueprint_equality_and_row_key_coverage() {
        let blueprint = blueprint();
        assert_eq!(blueprint, blueprint.clone());
        assert_eq!(
            blueprint.row_keys(),
            [
                "name",
                "fps",
                "width",
                "height",
                "link",
                "expression",
                "resolution",
                "background",
                "cancel",
                "create",
            ]
        );
        blueprint
            .validate()
            .expect("unique keys and footer buttons");
    }

    #[test]
    fn blueprint_validation_rejects_duplicate_keys_and_missing_footer_buttons() {
        let mut duplicate = blueprint();
        duplicate.rows.push(SheetRowSpec::Text(text("name")));
        assert_eq!(
            duplicate.validate(),
            Err(SheetError::DuplicateKey("name".into()))
        );

        let mut missing = blueprint();
        missing.footer.push("missing".into());
        assert_eq!(
            missing.validate(),
            Err(SheetError::MissingButton("missing".into()))
        );
    }

    #[test]
    fn adapter_separates_continuous_changes_from_end_edit_commits() {
        let changed = streamed_change("width", "192".into(), EditPolicy::CONTINUOUS);
        assert_eq!(
            changed,
            Some(SheetEvent::Changed {
                id: "width".into(),
                value: "192".into(),
            })
        );
        assert_eq!(
            streamed_change("width", "192".into(), EditPolicy::END_EDITING),
            None
        );
        let committed = committed_edit("width", "1920".into());
        assert_eq!(
            committed,
            SheetEvent::Committed {
                id: "width".into(),
                value: "1920".into(),
            }
        );
        assert_ne!(changed, Some(committed));
        assert_eq!(control_action("width", true), None);
        assert_eq!(
            control_action("create", false),
            Some(SheetEvent::Action("create".into()))
        );

        let mut adapter = SheetEventAdapter::default();
        assert_eq!(
            adapter.changed("width", "19".into(), EditPolicy::CONTINUOUS),
            Some(SheetEvent::Changed {
                id: "width".into(),
                value: "19".into(),
            })
        );
        assert_eq!(
            adapter.committed("width", "1920".into()),
            Some(SheetEvent::Committed {
                id: "width".into(),
                value: "1920".into(),
            })
        );
        assert_eq!(
            adapter.action("width", "1920".into(), true),
            None,
            "AppKit's end-edit action does not duplicate the delegate commit"
        );
        adapter.begin_edit();
        assert_eq!(
            adapter.action("width", "1920".into(), true),
            Some(SheetEvent::Committed {
                id: "width".into(),
                value: "1920".into(),
            }),
            "the editable control action is still a commit when no delegate event arrives"
        );
        assert_eq!(adapter.committed("width", "1920".into()), None);
        assert_eq!(
            adapter.action("create", String::new(), false),
            Some(SheetEvent::Action("create".into()))
        );
    }

    #[test]
    fn surface_blueprint_lowers_precompose_choices_and_wide_layout() {
        let draft = crate::dialogs::PrecomposeDraft {
            name: "Pre-comp 1".into(),
            layer_name: Some("Layer".into()),
            can_leave: true,
            leave: false,
            adjust_duration: true,
            size_to_selection: false,
            open_after: true,
        };
        let surface = draft.surface(
            crate::surfaces::dialog_model::DialogId("p".into()),
            crate::surfaces::dialog_model::WindowId("w".into()),
        );
        let blueprint = surface_blueprint(&surface);
        assert!(blueprint.wide);
        assert!(
            blueprint.rows.iter().any(|row| matches!(
                row,
                SheetRowSpec::Choice(choice)
                    if choice.id == "leave" && choice.style == SheetChoiceStyle::Radio
            )),
            "leave radio: {:?}",
            blueprint.rows
        );
        assert!(
            blueprint.rows.iter().any(|row| matches!(
                row,
                SheetRowSpec::Choice(choice)
                    if choice.id == "adjust" && choice.style == SheetChoiceStyle::Checkbox && choice.selected
            )),
            "adjust checkbox: {:?}",
            blueprint.rows
        );
        assert_eq!(blueprint.footer, ["cancel", "apply"]);
        blueprint.validate().expect("precompose blueprint validates");
    }

    #[test]
    fn surface_blueprint_lowers_interpret_groups_to_headings() {
        let surface = crate::surfaces::interpret_model::surface(
            crate::surfaces::dialog_model::DialogId("i".into()),
            crate::surfaces::dialog_model::WindowId("w".into()),
            "Clip.mov",
            true,
            &pm_media::interpret::Interpretation::default(),
            None,
            false,
        );
        let blueprint = surface_blueprint(&surface);
        let headings = blueprint
            .rows
            .iter()
            .filter_map(|row| match row {
                SheetRowSpec::Heading(heading) => Some(heading.title.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            headings,
            ["Color", "Alpha", "Frame Rate", "Fields", "Pixel Aspect", "HDR"]
        );
        assert_eq!(blueprint.line.as_deref(), Some("Clip.mov"));
        blueprint.validate().expect("interpret blueprint validates");
    }

    #[test]
    fn sheet_keys_dispatch_configured_actions_only_when_enabled() {
        let keys = ("create".to_owned(), "cancel".to_owned());
        assert_eq!(
            sheet_key_action(Some(&keys), SheetKeyCommand::Submit),
            Some("create")
        );
        assert_eq!(
            sheet_key_action(Some(&keys), SheetKeyCommand::Cancel),
            Some("cancel")
        );
        assert_eq!(sheet_key_action(None, SheetKeyCommand::Submit), None);
        assert_eq!(sheet_key_action(None, SheetKeyCommand::Cancel), None);
    }

    #[test]
    fn linked_size_rebalances_only_on_end_edit_or_submit_pair_rules() {
        let changed = SheetEvent::Changed {
            id: "width".into(),
            value: "2000".into(),
        };
        assert_eq!(
            size_edit_decision(&changed, true, "2000", "1080", "1920", "1080", "create"),
            SizeEditDecision::None,
            "a continuous intermediate edit must not rebalance the linked aspect"
        );
        assert_eq!(
            size_edit_decision(&changed, false, "2000", "1080", "1920", "1080", "create"),
            SizeEditDecision::AcceptPair {
                width: "2000".into(),
                height: "1080".into(),
            }
        );

        let committed = SheetEvent::Committed {
            id: "width".into(),
            value: "2000".into(),
        };
        assert_eq!(
            size_edit_decision(&committed, true, "2000", "1080", "1920", "1080", "create"),
            SizeEditDecision::Rebalance {
                width: true,
                draft: "2000".into(),
            },
            "commit-on-end-editing is the aspect-rebalance point"
        );
        assert_eq!(
            size_edit_decision(
                &SheetEvent::Committed {
                    id: "height".into(),
                    value: "1080".into(),
                },
                true,
                "1920",
                "1080",
                "1920",
                "1080",
                "create",
            ),
            SizeEditDecision::None
        );
        assert_eq!(
            size_edit_decision(&committed, false, "2000", "1125", "1920", "1080", "create"),
            SizeEditDecision::AcceptPair {
                width: "2000".into(),
                height: "1125".into(),
            },
            "an unlocked commit keeps both visible drafts"
        );
        assert_eq!(
            size_edit_decision(
                &SheetEvent::Action("create".into()),
                true,
                "2000",
                "1125",
                "1920",
                "1080",
                "create",
            ),
            SizeEditDecision::AcceptPair {
                width: "2000".into(),
                height: "1125".into(),
            },
            "submit reads exactly what the fields show even while linked"
        );
    }
}
