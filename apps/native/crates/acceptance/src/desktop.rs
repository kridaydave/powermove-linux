//! Optional Linux GPUI controller receipts for the supported pinned keys.
use crate::runner::Filter;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

const GROUP_SPLIT: &str = "apps/desktop/e2e/pro-editor-shortcuts.spec.ts#L24";
const GROUP_SPLIT_SHA: &str = "fcdabf5996f0c3c0a563258f51eec44c9c2b249579fe3d90c531baca8fa1ccb2";

pub(crate) fn run(
    executable: &Path,
    snapshot: &Value,
    declarations: &Value,
    filter: &Filter,
) -> Result<BTreeMap<String, Option<String>>, String> {
    if filter
        .workflow
        .as_deref()
        .is_some_and(|workflow| workflow != "W010")
    {
        return Ok(BTreeMap::new());
    }
    let mut cases = Vec::new();
    let group_split_id = format!("MAIN.E2E.{GROUP_SPLIT}");
    if filter.case.as_deref().is_none_or(|id| id == group_split_id)
        && declarations["cases"].as_array().is_some_and(|cases| {
            cases
                .iter()
                .any(|case| case["id"] == GROUP_SPLIT && case["sha256"] == GROUP_SPLIT_SHA)
        })
    {
        cases.push(json!({"id": group_split_id, "workflow": "group-split"}));
    }
    for binding in snapshot["bindings"]
        .as_array()
        .ok_or("Missing pinned bindings")?
    {
        let chord = binding["chord"].as_str().ok_or("Missing pinned chord")?;
        // Linux maps the platform accelerator to Ctrl. The independent macOS
        // physical Control bindings require a separate platform driver.
        if chord.split('+').any(|key| key == "ctrl") {
            continue;
        }
        let command = binding["command"]
            .as_str()
            .ok_or("Missing pinned command")?;
        if !matches!(
            command,
            "newSolid"
                | "newShape"
                | "undo"
                | "redo"
                | "split"
                | "delete"
                | "gotoStart"
                | "gotoEnd"
                | "prevFrame"
                | "nextFrame"
                | "stepFrames"
                | "toggleLayerControls"
                | "toolSelect"
                | "toolAnchor"
                | "toolHand"
                | "toolRotate"
                | "toolZoom"
        ) {
            continue;
        }
        let id = binding["id"].as_str().ok_or("Missing pinned binding id")?;
        for context in ["normal", "held"] {
            let id = format!("{id}.{context}");
            if filter.case.as_deref().is_some_and(|case| case != id) {
                continue;
            }
            cases.push(json!({
                "id": id,
                "chord": chord,
                "command": command,
                "args": binding["args"],
                "repeat": binding["repeat"],
                "held": context == "held",
            }));
        }
    }
    if cases.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut process = Command::new(executable)
        .arg("--acceptance-keyboard")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| format!("Start native desktop driver: {error}"))?;
    let input = serde_json::to_vec(&cases).map_err(|error| error.to_string())?;
    process
        .stdin
        .take()
        .unwrap()
        .write_all(&input)
        .map_err(|error| format!("Write native keyboard cases: {error}"))?;
    let output = process
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!("Native desktop driver exited {}", output.status));
    }
    let results: BTreeMap<String, Option<String>> = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("Read native desktop receipts: {error}"))?;
    if results.len() != cases.len()
        || cases
            .iter()
            .any(|case| !results.contains_key(case["id"].as_str().unwrap()))
    {
        return Err("Native desktop driver returned a different case inventory".into());
    }
    Ok(results)
}
