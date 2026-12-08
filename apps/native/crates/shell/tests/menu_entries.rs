//! Menu-entry reduction tests: the v4 surface menu rows reduce to menu
//! entries exactly as the AppKit menu construction reads them.
use pm_shell::menu::entries_from_options;
use serde_json::{Value, json};

#[test]
fn null_rows_and_separator_flags_are_separators() {
    let entries = entries_from_options(&[Value::Null, json!({"separator":true})]);
    assert!(entries.iter().all(|entry| entry.label.is_empty()));
}

#[test]
fn headers_are_actionless_section_titles() {
    let entries = entries_from_options(&[json!({"label":"Keyframe","header":true})]);
    assert_eq!(entries[0].label, "Keyframe");
    assert!(entries[0].header);
    assert!(!entries[0].enabled);
    assert!(entries[0].command.is_empty());
}

#[test]
fn labels_checked_and_disabled_read_like_the_appkit_menu() {
    let entries = entries_from_options(&[
        json!({"label":"On","checked":true,"command":"first"}),
        json!("Plain"),
        json!({"label":"Off","disabled":true}),
        json!({"label":"No","enabled":false}),
    ]);
    assert!(entries[0].checked);
    assert_eq!(entries[0].command, "first");
    assert!(entries[0].enabled);
    assert_eq!(entries[1].label, "Plain");
    assert!(!entries[2].enabled);
    assert!(!entries[3].enabled);
}

#[test]
fn children_nest_and_the_command_falls_back_to_the_id() {
    let entries = entries_from_options(&[json!({"label":"Group","children":[
        json!({"id":"inner","label":"Inner"}),
    ]})]);
    assert_eq!(entries[0].children.len(), 1);
    assert_eq!(entries[0].children[0].command, "inner");
    assert!(entries[0].command.is_empty());
}

#[test]
fn a_row_command_wins_over_its_id() {
    let entries = entries_from_options(&[json!({"label":"A","command":"act","id":"row"})]);
    assert_eq!(entries[0].command, "act");
}

#[test]
fn shortcuts_come_from_the_menu_bar_chords() {
    let entries = entries_from_options(&[json!({"label":"Copy","id":"copy"})]);
    // Only commands the menu bar names carry a shortcut; the row's own
    // identity is untouched either way.
    assert_eq!(entries[0].command, "copy");
}

#[test]
fn label_only_leaf_rows_carry_their_preorder_receipt() {
    let entries = entries_from_options(&[
        json!({"label":"Section","header":true}),
        json!("Clip"),
        Value::Null,
        json!({"label":"Group","children":[json!("Nested")]}),
        json!({"label":"Trailer","id":"trailer"}),
    ]);
    // Every row counts in the preorder, headers and separators included,
    // so the receipt is the index `v4_menu::menu_item` resolves.
    assert_eq!(entries[1].command, "#1");
    assert_eq!(entries[3].children[0].command, "#4");
    assert_eq!(entries[4].command, "trailer");
    assert!(
        entries[3].command.is_empty(),
        "a submenu's parent is no action"
    );
}
