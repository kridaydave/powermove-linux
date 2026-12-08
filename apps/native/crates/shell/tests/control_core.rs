//! Direct-dispatch tests of the GPUI control core: control-spec-to-control
//! construction and the events each interaction sends, driven without a
//! windowing harness or input injection.
use pm_shell::control::{ControlSpecData, Kind};
use pm_shell::control_gpui::ControlCore;
use serde_json::{Value, json};

fn spec(kind: Kind, value: Value) -> ControlSpecData {
    ControlSpecData::new(kind, "Label", "test.control", value)
}

fn core(data: ControlSpecData) -> ControlCore {
    ControlCore::new(data.as_spec())
}

#[test]
fn every_kind_builds_and_measures() {
    for kind in [
        Kind::Popup,
        Kind::PopupTrigger,
        Kind::Checkbox,
        Kind::Radio,
        Kind::Switch,
        Kind::Push,
        Kind::Segmented,
        Kind::Slider,
        Kind::Search,
        Kind::Text,
        Kind::Well,
    ] {
        let mut data = spec(kind, json!(false));
        if matches!(kind, Kind::Popup | Kind::Segmented) {
            data.options = vec![
                json!({"label":"One","v":"a"}),
                json!({"label":"Two","v":"b"}),
            ];
        }
        let control = core(data);
        let (width, height) = control.measure(pm_shell::scale());
        assert!(width > 0. && height > 0., "{kind:?} measures a size");
    }
}

#[test]
fn a_push_button_press_sends_null() {
    let mut control = core(spec(Kind::Push, Value::Null));
    assert_eq!(control.press(), vec![Value::Null]);
}

#[test]
fn a_disabled_control_sends_nothing() {
    let mut control = core(spec(Kind::Push, Value::Null));
    control.set_enabled(false);
    assert!(control.press().is_empty());
    assert!(control.toggle().is_empty());
    assert!(control.insert_text("a").is_empty());
}

#[test]
fn a_switch_flips_and_reports_its_state() {
    let mut control = core(spec(Kind::Switch, json!(false)));
    assert_eq!(control.toggle(), vec![json!(true)]);
    assert_eq!(control.toggle(), vec![json!(false)]);
}

#[test]
fn a_radio_button_does_not_switch_itself_off() {
    let mut control = core(spec(Kind::Radio, json!(true)));
    assert!(control.toggle().is_empty());
    assert_eq!(control.spec().value, json!(true));
}

#[test]
fn a_popup_choice_sends_the_rows_value_and_closes() {
    let mut data = spec(Kind::Popup, json!("a"));
    data.options = vec![
        json!({"label":"Alpha","v":"a"}),
        json!({"label":"Beta","v":"b"}),
    ];
    let mut control = core(data);
    control.press();
    assert!(control.is_open(), "the bezel opens the menu");
    assert_eq!(control.choose(1), vec![json!("b")]);
    assert!(!control.is_open(), "a choice closes the menu");
    assert_eq!(control.spec().value, json!("b"));
    assert_eq!(control.popup_title(), "Beta");
}

#[test]
fn a_segmented_choice_sends_the_index() {
    let mut data = spec(Kind::Segmented, json!(0));
    data.options = vec![json!({"label":"One"}), json!({"label":"Two"})];
    let mut control = core(data);
    assert_eq!(control.choose_segment(1), vec![json!(1)]);
    assert!(
        control.choose_segment(7).is_empty(),
        "an out-of-range segment sends nothing"
    );
}

#[test]
fn a_slider_sends_its_value_once_the_drag_ends() {
    let mut data = spec(Kind::Slider, json!(2.));
    data.options = vec![json!({"min":0.,"max":4.,"step":0.5})];
    let mut control = core(data);
    control.slide_to(2.6);
    assert_eq!(control.spec().value, json!(2.5));
    assert_eq!(control.end_slide(), vec![json!(2.5)]);
    assert!(
        control.end_slide().is_empty(),
        "the release value goes out once"
    );
    assert_eq!(control.nudge(true), vec![json!(3.)]);
    assert_eq!(control.nudge(false), vec![json!(2.5)]);
}

#[test]
fn a_search_field_sends_text_as_it_is_typed_and_navigation_keys() {
    let mut control = core(spec(Kind::Search, json!("")));
    assert_eq!(control.insert_text("a"), vec![json!("a")]);
    assert_eq!(control.insert_text("b"), vec![json!("ab")]);
    assert_eq!(control.delete_backward(), vec![json!("a")]);
    assert_eq!(
        control.key_down("enter", None),
        vec![json!({"key":"Enter"})]
    );
    assert_eq!(
        control.key_down("down", None),
        vec![json!({"key":"ArrowDown"})]
    );
    assert_eq!(control.key_down("x", Some("x")), vec![json!("ax")]);
}

#[test]
fn a_plain_field_keeps_tab_and_sends_no_arrow_down() {
    let mut control = core(spec(Kind::Text, json!("")));
    assert_eq!(control.key_down("tab", None), vec![json!({"key":"Tab"})]);
    assert!(control.key_down("down", None).is_empty());
}

#[test]
fn a_code_field_keeps_at_most_six_digits() {
    let mut data = spec(Kind::Text, json!(""));
    data.symbol = Some("code".into());
    let mut control = core(data);
    assert_eq!(control.insert_text("12ab3456789"), vec![json!("123456")]);
}

#[test]
fn keys_drive_toggles_sliders_and_popups() {
    let mut switch = core(spec(Kind::Switch, json!(false)));
    assert_eq!(switch.key_down("space", None), vec![json!(true)]);
    let mut slider = core(spec(Kind::Slider, json!(0.5)));
    assert!(!slider.key_down("right", None).is_empty());
    let mut data = spec(Kind::Popup, json!("a"));
    data.options = vec![json!("a")];
    let mut popup = core(data);
    popup.key_down("down", None);
    assert!(popup.is_open());
    popup.key_down("escape", None);
    assert!(!popup.is_open());
}

#[test]
fn set_value_replaces_the_value_and_rows() {
    let mut data = spec(Kind::Popup, json!("a"));
    data.options = vec![json!({"label":"Alpha","v":"a"})];
    let mut control = core(data);
    control.set_value(json!("c"), vec![json!({"label":"Gamma","v":"c"})]);
    assert_eq!(control.spec().value, json!("c"));
    assert_eq!(control.popup_title(), "Gamma");
}

#[test]
fn a_owned_spec_is_the_contract_the_core_is_built_from() {
    let mut data = spec(Kind::Popup, json!("a"));
    data.inline = true;
    data.pull = true;
    data.glass = true;
    let control = core(data.clone());
    assert_eq!(control.spec(), &data);
}

#[test]
fn a_disabled_segment_cannot_be_chosen() {
    let mut data = spec(Kind::Segmented, json!(0));
    data.options = vec![
        json!({"label":"One"}),
        json!({"label":"Two","disabled":true}),
    ];
    let mut control = core(data);
    assert!(
        control.choose_segment(1).is_empty(),
        "AppKit disables the segment itself: no choice, no event"
    );
    assert_eq!(control.spec().value, json!(0));
    assert_eq!(control.choose_segment(0), vec![json!(0)]);
}

#[test]
fn the_keyboard_drives_an_open_popup() {
    let mut data = spec(Kind::Popup, json!("a"));
    data.options = vec![
        json!({"label":"Alpha","v":"a"}),
        json!({"label":"Beta","v":"b","disabled":true}),
        json!({"label":"Gamma","v":"c"}),
    ];
    let mut control = core(data);
    assert!(control.key_down("down", None).is_empty());
    assert!(control.is_open(), "down opens the menu");
    assert_eq!(control.highlight(), Some(0), "the chosen row is seated");
    control.key_down("down", None);
    assert_eq!(
        control.highlight(),
        Some(2),
        "the step skips the disabled row"
    );
    control.key_down("down", None);
    assert_eq!(control.highlight(), Some(0), "the menu wraps at its end");
    control.key_down("up", None);
    assert_eq!(control.highlight(), Some(2));
    assert_eq!(
        control.key_down("enter", None),
        vec![json!("c")],
        "enter chooses the highlighted row"
    );
    assert!(!control.is_open());
    assert_eq!(control.spec().value, json!("c"));
}

#[test]
fn escape_dismisses_an_open_popup_without_a_choice() {
    let mut data = spec(Kind::Popup, json!("a"));
    data.options = vec![
        json!({"label":"Alpha","v":"a"}),
        json!({"label":"Beta","v":"b"}),
    ];
    let mut control = core(data);
    control.key_down("down", None);
    control.key_down("down", None);
    assert!(control.key_down("escape", None).is_empty());
    assert!(!control.is_open());
    assert_eq!(control.highlight(), None);
    assert_eq!(control.spec().value, json!("a"));
}

#[test]
fn a_disabled_popup_row_sends_nothing() {
    let mut data = spec(Kind::Popup, json!("a"));
    data.options = vec![
        json!({"label":"Alpha","v":"a"}),
        json!({"label":"Beta","v":"b","disabled":true}),
    ];
    let mut control = core(data);
    control.press();
    assert!(control.choose(1).is_empty());
    assert_eq!(control.spec().value, json!("a"));
}

fn rows(text: &str) -> Vec<Value> {
    serde_json::from_str(text).unwrap()
}

fn popup(options: Vec<Value>) -> ControlCore {
    let mut data = spec(Kind::Popup, json!("a"));
    data.options = options;
    core(data)
}

#[test]
fn popup_choice_uses_menu_preorder_through_headers_and_nested_rows() {
    let mut control = popup(rows(
        r#"[
            {"header": true, "label": "Formats"},
            null,
            {"label": "A", "v": "a"},
            {"label": "More", "children": [
                {"label": "B", "v": "b"},
                {"separator": true},
                {"label": "C", "v": "c"}
            ]}
        ]"#,
    ));
    assert_eq!(control.choose(3), Vec::<Value>::new());
    assert_eq!(control.choose(4), vec![json!("b")]);
    assert_eq!(control.popup_title(), "B");
    assert_eq!(control.choose(6), vec![json!("c")]);
    assert_eq!(control.choose(1), Vec::<Value>::new());
}

#[test]
fn popup_keyboard_highlight_follows_the_same_preorder_rows() {
    let mut control = popup(rows(
        r#"[
            {"header": true, "label": "Formats"},
            {"label": "A", "v": "a"},
            {"label": "More", "children": [
                {"label": "B", "v": "b"},
                {"label": "C", "v": "c", "disabled": true},
                {"label": "D", "v": "d"}
            ]}
        ]"#,
    ));
    control.press();
    assert_eq!(control.highlight(), Some(1));
    assert_eq!(control.key_down("down", None), Vec::<Value>::new());
    assert_eq!(control.highlight(), Some(3));
    assert_eq!(control.key_down("down", None), Vec::<Value>::new());
    assert_eq!(control.highlight(), Some(5));
    assert_eq!(control.key_down("enter", None), vec![json!("d")]);
}

#[test]
fn menu_entries_keep_the_same_preorder_receipts() {
    let options = rows(
        r#"[
            {"header": true, "label": "Formats"},
            {"label": "A"},
            {"label": "More", "children": [
                {"label": "B"},
                {"separator": true},
                {"label": "C", "command": "see"}
            ]}
        ]"#,
    );
    let entries = pm_shell::menu::entries_from_options(&options);
    assert_eq!(entries[1].command, "#1");
    assert_eq!(entries[2].children[0].command, "#3");
    assert_eq!(entries[2].children[2].command, "see");
}

#[test]
fn popup_rows_enabled_false_are_inert_like_the_menu_model() {
    let mut control = popup(rows(
        r#"[
            {"label": "A", "v": "a"},
            {"label": "B", "v": "b", "enabled": false}
        ]"#,
    ));
    assert_eq!(control.choose(1), Vec::<Value>::new());
    control.press();
    assert_eq!(control.highlight(), Some(0));
    assert_eq!(control.key_down("down", None), Vec::<Value>::new());
    assert_eq!(control.highlight(), Some(0));
}

#[test]
fn colour_well_press_and_keyboard_emit_the_same_activation() {
    let mut data = spec(Kind::Well, json!("#336699"));
    data.well = true;
    let mut control = core(data);
    assert_eq!(control.press(), vec![Value::Null]);
    assert_eq!(control.key_down("enter", None), vec![Value::Null]);
    assert_eq!(control.key_down("x", Some("x")), Vec::<Value>::new());
}
