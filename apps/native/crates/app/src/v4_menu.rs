//! Portable menu model for native surface controls: the rows are
//! `serde_json` values, the placement is window geometry, and preorder
//! indices name rows identically on every platform. The AppKit construction
//! and tracking live in `v4_native` (macOS); Linux reduces rows to
//! `pm_shell::MenuEntry` with `pm_shell::menu::entries_from_options`.
// Compiled on Linux ahead of its callers: the contract is this chunk's
// deliverable; surface migrations consume it in later chunks.
#![allow(dead_code)]

use serde_json::Value;

/// Where a system menu opens: under the pointer (a right-click), or hanging
/// from the button or row that opened it (window points), below it or above
/// it, at least as wide as it, its leading edge on the control's.
#[derive(Clone, Copy, Debug)]
pub enum Place {
    Pointer,
    Below(gpui::Bounds<gpui::Pixels>),
    Above(gpui::Bounds<gpui::Pixels>),
}

/// Preorder identity keeps existing flat menu indices unchanged and gives every
/// nested item its own receipt. Separators and submenu headers are never actions.
pub fn menu_item(options: &[Value], index: usize) -> Option<&Value> {
    fn find<'a>(options: &'a [Value], index: usize, next: &mut usize) -> Option<&'a Value> {
        for option in options {
            let current = *next;
            *next += 1;
            if current == index {
                return Some(option);
            }
            if let Some(found) = find(children(option), index, next) {
                return Some(found);
            }
        }
        None
    }
    find(options, index, &mut 0)
}
pub(crate) fn children(option: &Value) -> &[Value] {
    option
        .get("children")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The same winning providers and saved recents used by the Effects panel.
pub fn effect_options(state: &pm_kernel::state::StateSnapshot) -> Vec<Value> {
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};
    let mut providers = BTreeMap::new();
    for entry in state.registries.get("effects").into_iter().flatten() {
        providers.insert(entry.id.clone(), &entry.definition);
    }
    let item = |id: &str, definition: &pm_model::Value| json!({"id":id,"label":definition.get("label").and_then(pm_model::Value::as_str).unwrap_or(id)});
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    let recent = state
        .settings
        .get("ext.builtin.effects")
        .and_then(|v| v.get("pm.fx.recent"))
        .and_then(pm_model::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(pm_model::Value::as_str)
        .filter(|id| seen.insert((*id).to_owned()))
        .filter_map(|id| providers.get(id).map(|definition| item(id, definition)))
        .take(8)
        .collect::<Vec<_>>();
    if !recent.is_empty() {
        result.push(json!({"label":"Recent","children":recent}));
    }
    let mut groups = BTreeMap::<String, Vec<Value>>::new();
    for (id, definition) in providers {
        let group = definition
            .get("group")
            .and_then(pm_model::Value::as_str)
            .unwrap_or("");
        groups
            .entry(group.into())
            .or_default()
            .push(item(&id, definition));
    }
    for (group, items) in groups {
        if group.is_empty() {
            result.extend(items);
        } else {
            result.push(json!({"label":group,"children":items}));
        }
    }
    result
}


#[cfg(test)]
mod menu_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn nested_choices_keep_flat_receipts_and_do_not_alias_the_next_action() {
        let options = vec![
            json!({"id":"a"}),
            Value::Null,
            json!({"label":"Group","children":[json!({"id":"b"}),json!({"label":"Nested","children":[json!({"id":"c"})]})]}),
            json!({"id":"d"}),
        ];
        for (index, id) in [(0, "a"), (3, "b"), (5, "c"), (6, "d")] {
            assert_eq!(menu_item(&options, index).unwrap()["id"], id);
        }
        assert!(menu_item(&options, 7).is_none());
    }
    #[test]
    fn effect_groups_use_the_winning_provider_and_only_retained_recent_ids() {
        use pm_kernel::{
            Writer,
            state::{Registration, StateOp, StateTransaction},
        };
        let mut state = pm_kernel::state::StateSnapshot::default();
        for (token, id, label, group) in [
            ("first", "a", "Old", "Blur"),
            ("second", "a", "New", "Light"),
            ("third", "b", "Other", "Blur"),
        ] {
            state = state
                .stage(StateTransaction {
                    expected_revision: None,
                    ops: vec![StateOp::Register {
                        registry: "effects".into(),
                        entry: Registration {
                            project: None,
                            token: token.into(),
                            owner: Writer {
                                realm: 1,
                                generation: 1,
                            },
                            id: id.into(),
                            definition: pm_model::json::parse(
                                &json!({"label":label,"group":group}).to_string(),
                            )
                            .unwrap(),
                        },
                    }],
                })
                .unwrap()
                .0;
        }
        std::sync::Arc::make_mut(&mut state.settings).insert(
            "ext.builtin.effects".into(),
            pm_model::json::parse(r#"{"pm.fx.recent":["missing","a","a","b"]}"#).unwrap(),
        );
        let options = effect_options(&state);
        assert_eq!(options[0]["label"], "Recent");
        assert_eq!(options[0]["children"].as_array().unwrap().len(), 2);
        assert_eq!(options[0]["children"][0]["label"], "New");
        assert_eq!(options[1]["label"], "Blur");
        assert_eq!(options[1]["children"].as_array().unwrap().len(), 1);
        assert_eq!(options[2]["label"], "Light");
    }
}
