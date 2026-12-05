//! The pinned keyboard harness submits GPUI input to the same window and
//! controller used at launch. Its cases check dispatch and document/UI state.
use super::{Editor, SessionSource, audio, engine, project, workspace};
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{
    AsyncApp, Entity, Global, KeyDownEvent, Keystroke, PlatformInput, WindowHandle, WindowOptions,
};
use pm_kernel::{Caller, KernelActor, KernelConfig, Request, SelectionCall};
use pm_shell::Command;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc, time::Duration};

#[derive(Default)]
pub(crate) struct DispatchTrace {
    pub commands: RefCell<Vec<Command>>,
    pub panel_errors: RefCell<Vec<String>>,
}
impl Global for DispatchTrace {}

type Workspace = WindowHandle<pm_shell::view::Editor>;

pub(super) fn run() -> Result<()> {
    let cases: Vec<Value> = serde_json::from_reader(std::io::stdin().lock())?;
    let profile = tempfile::tempdir()?;
    let fonts = engine::Fonts::start()?;
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(profile.path().join("journals")),
        backup_root: Some(profile.path().join("backups")),
        text: Some(fonts.kernel()),
        ..Default::default()
    });
    let audio = audio::Audio::new()?;
    let rendered_fonts = fonts.render();
    let kernel = actor.handle();
    let directory = profile.path().to_owned();
    let mcp = crate::mcp::Host::new(kernel.clone(), directory.clone());
    let out = Rc::new(RefCell::new(None));
    let report = out.clone();
    pm_shell::linux::run(move |cx| {
        cx.set_global(DispatchTrace::default());
        cx.set_gpu_requirements(Box::new(engine::preview_device_requirements()));
        match workspace::open(
            WindowOptions::default(),
            kernel,
            directory,
            rendered_fonts,
            audio,
            mcp,
            None,
            cx,
        ) {
            Ok((window, editor)) => {
                cx.spawn(async move |cx| {
                    let mut verdicts = serde_json::Map::new();
                    for case in cases {
                        let Some(id) = case["id"].as_str() else {
                            continue;
                        };
                        let result = if case["workflow"] == "group-split" {
                            group_split(window, &editor, cx).await
                        } else {
                            check(&case, window, &editor, cx).await
                        };
                        verdicts.insert(
                            id.into(),
                            json!(result.err().map(|error| error.to_string())),
                        );
                    }
                    *report.borrow_mut() = Some(Ok(Value::Object(verdicts)));
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
            Err(error) => {
                *report.borrow_mut() = Some(Err(error));
                cx.quit();
            }
        }
    })?;
    actor.shutdown();
    let report = out
        .borrow_mut()
        .take()
        .context("Desktop closed before reporting")??;
    println!("{report}");
    Ok(())
}

#[derive(Debug, PartialEq)]
struct State {
    layers: Vec<(String, String)>,
    frame: i64,
    controls: bool,
    tool: String,
    revision: u64,
}

fn state(editor: &Editor) -> Option<State> {
    let published = editor.published.as_ref()?;
    let model = editor.viewer.model.as_ref()?;
    let layers = pm_kernel::model::list_layers(
        published.snapshot.root()?,
        published.snapshot.open_comp().as_deref(),
    )
    .into_iter()
    .map(|layer| (layer.id, layer.kind))
    .collect();
    Some(State {
        layers,
        frame: (editor.time * model.transport.fps).round() as i64,
        controls: model.chrome.show_controls,
        tool: editor.viewer.tool.clone(),
        revision: published.revision(),
    })
}

async fn wait(
    editor: &Entity<Editor>,
    cx: &mut AsyncApp,
    condition: impl Fn(&Editor) -> bool,
) -> Result<()> {
    for _ in 0..240 {
        if cx.update(|cx| condition(editor.read(cx))) {
            return Ok(());
        }
        cx.background_executor()
            .timer(Duration::from_millis(15))
            .await;
    }
    bail!("Desktop controller did not settle");
}

async fn check(
    case: &Value,
    window: Workspace,
    editor: &Entity<Editor>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let command = case["command"].as_str().context("No command")?;
    let chord = case["chord"].as_str().context("No chord")?;
    let args = case["args"].as_array().context("No arguments")?;
    let held = case["held"].as_bool().unwrap_or(false);
    let expected = !held || case["repeat"] == true;
    wait(editor, cx, |editor| editor.ready && !editor.busy).await?;
    let previous = cx.update(|cx| {
        editor
            .read(cx)
            .published
            .as_ref()
            .map(|p| p.snapshot.doc_id)
    });
    let mut project_json = project::new_project();
    let (_, pm_kernel::Command::Layer(pm_kernel::LayerCommand::Add(mut add))) = project::add_layer(
        "solid",
        Some("Fixture layer".into()),
        0.,
        Some(5.),
        Default::default(),
    ) else {
        unreachable!()
    };
    add.id = "fixture".into();
    // Give the kernel a regular document snapshot as the starting point.
    let mut store = pm_kernel::DocumentStore::new_untitled(project_json);
    store.transact(
        "Fixture",
        pm_kernel::Origin::Interface,
        &[pm_kernel::LayerCommand::Add(add).into()],
    )?;
    project_json = store.root().context("Missing fixture")?.to_value();
    cx.update(|cx| {
        editor.update(cx, |editor, cx| {
            editor.open(SessionSource::New(project_json), cx)
        })
    });
    wait(editor, cx, |editor| {
        !editor.busy
            && editor
                .published
                .as_ref()
                .is_some_and(|p| Some(p.snapshot.doc_id) != previous)
    })
    .await?;
    let (kernel, project_id, document) = cx.update(|cx| {
        let editor = editor.read(cx);
        let published = editor.published.as_ref().unwrap();
        (
            editor.kernel.clone(),
            published.project.clone(),
            published.snapshot.doc_id,
        )
    });
    kernel
        .call(
            &project_id,
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["fixture".into()],
                    add: false,
                },
            )
            .with_document(document),
        )
        .await
        .context("Selection service stopped")??;
    wait(editor, cx, |editor| {
        editor
            .published
            .as_ref()
            .is_some_and(|p| p.selection.layers() == ["fixture"])
    })
    .await?;
    cx.update(|cx| editor.update(cx, |editor, cx| editor.seek(2., cx)));
    if matches!(command, "undo" | "redo") {
        cx.update(|cx| editor.update(cx, |editor, cx| editor.add("solid", cx)));
        wait(editor, cx, |editor| {
            !editor.busy && state(editor).is_some_and(|s| s.layers.len() == 2)
        })
        .await?;
    }
    if command == "redo" {
        cx.update(|cx| editor.update(cx, |editor, cx| editor.history(false, cx)));
        wait(editor, cx, |editor| {
            !editor.busy && state(editor).is_some_and(|s| s.layers.len() == 1)
        })
        .await?;
    }
    if command == "toolSelect" {
        cx.update(|cx| {
            editor.update(cx, |editor, cx| {
                editor.viewer_command("toolHand", &[], false, cx);
            })
        });
    }
    let before = cx.update(|cx| {
        cx.global::<DispatchTrace>().commands.borrow_mut().clear();
        state(editor.read(cx)).unwrap()
    });
    dispatch(window, chord, held, cx)?;
    let changed = |state: &State| -> bool {
        match command {
            "newSolid" | "newShape" => {
                let kind = if command == "newSolid" {
                    "solid"
                } else {
                    "shape"
                };
                let new = state
                    .layers
                    .iter()
                    .filter(|(id, _)| id != "fixture")
                    .collect::<Vec<_>>();
                state.layers.len() == 2 && new.len() == 1 && new[0].1 == kind
            }
            "undo" | "delete" => state.layers.len() + 1 == before.layers.len(),
            "redo" | "split" => {
                state.layers.len() == before.layers.len() + 1
                    && state.layers.iter().all(|(_, kind)| kind == "solid")
            }
            "gotoStart" => state.frame == 0,
            "gotoEnd" => state.frame == 149,
            "prevFrame" => state.frame == before.frame - 1,
            "nextFrame" => state.frame == before.frame + 1,
            "stepFrames" => args
                .first()
                .and_then(Value::as_i64)
                .is_some_and(|by| state.frame == before.frame + by),
            "toggleLayerControls" => state.controls != before.controls,
            "toolSelect" | "toolAnchor" | "toolHand" | "toolRotate" | "toolZoom" => {
                state.tool == command
            }
            _ => false,
        }
    };
    if expected {
        if wait(editor, cx, |editor| {
            !editor.busy && state(editor).is_some_and(|s| changed(&s))
        })
        .await
        .is_err()
        {
            let observed = cx.update(|cx| {
                format!(
                    "{:?}, receipts {:?}",
                    state(editor.read(cx)),
                    cx.global::<DispatchTrace>().commands.borrow()
                )
            });
            bail!("{command} did not produce its expected postcondition: {observed}");
        }
    } else {
        // A repeated key whose pinned binding ignores repeats must also leave
        // enough time for an accidentally queued native edit to publish.
        cx.background_executor()
            .timer(Duration::from_millis(160))
            .await;
    }
    cx.update(|cx| {
        let state = state(editor.read(cx)).context("No active fixture")?;
        let received = cx.global::<DispatchTrace>().commands.borrow();
        if expected {
            ensure!(changed(&state), "Unexpected native state: {state:?}");
            ensure!(
                received.len() == 1 && received[0].name == command && received[0].args == *args,
                "Expected exactly one {command} {args:?}, got {received:?}"
            );
            ensure!(
                received[0].token.is_some(),
                "The receipt did not originate at the keyboard"
            );
        } else {
            ensure!(
                state == before && received.is_empty(),
                "Held key changed state: {state:?}, {received:?}"
            );
        }
        Ok::<(), anyhow::Error>(())
    })
}

fn dispatch(window: Workspace, chord: &str, held: bool, cx: &mut AsyncApp) -> Result<()> {
    let mut keystroke = Keystroke::parse(&chord.replace('+', "-").replace("cmd-", "ctrl-"))
        .map_err(|error| anyhow::anyhow!("Invalid keystroke: {error:?}"))?;
    // The Linux platform uses Control for the shell's primary accelerator.
    keystroke.modifiers.platform = false;
    window.update(cx, |shell, window, cx| shell.focus_canvas(window, cx))?;
    gpui::AnyWindowHandle::from(window).update(cx, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: held,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }), cx);
    })?;
    Ok(())
}

async fn group_split(window: Workspace, editor: &Entity<Editor>, cx: &mut AsyncApp) -> Result<()> {
    let mut fixture = project::new_project();
    let root = fixture.as_object_mut().expect("fixture project object");
    for (key, number) in [("w", 640.), ("h", 360.), ("dur", 8.)] {
        root.insert(key, pm_model::Value::Number(number));
    }
    root.insert("name", pm_model::Value::from("Pro shortcut proof"));
    root.insert(
        "work",
        pm_model::Value::Array(vec![
            pm_model::Value::Number(0.),
            pm_model::Value::Number(8.),
        ]),
    );
    let mut commands = Vec::new();
    for (index, name) in ["Back", "Middle", "Front"].into_iter().enumerate() {
        let (_, pm_kernel::Command::Layer(pm_kernel::LayerCommand::Add(mut layer))) =
            project::add_layer("solid", Some(name.into()), 0., Some(8.), Default::default())
        else {
            unreachable!()
        };
        layer.id = name.into();
        layer.index = Some(index);
        layer.properties.insert(
            "position.x",
            pm_model::Value::Number(100. + index as f64 * 100.),
        );
        layer
            .properties
            .insert("position.y", pm_model::Value::Number(180.));
        commands.push(pm_kernel::LayerCommand::Add(layer).into());
    }
    commands.push(
        pm_kernel::GroupCommand::Group {
            layer_ids: vec!["Back".into(), "Middle".into()],
            group_id: "pair".into(),
            name: Some("Pair".into()),
            time: 4.,
        }
        .into(),
    );
    let mut store = pm_kernel::DocumentStore::new_untitled(fixture);
    store.transact("Fixture", pm_kernel::Origin::Interface, &commands)?;
    let fixture = store.root().context("Fixture failed to open")?.to_value();
    wait(editor, cx, |editor| editor.ready && !editor.busy).await?;
    cx.update(|cx| {
        editor.update(cx, |editor, cx| {
            editor.open(SessionSource::New(fixture), cx)
        })
    });
    wait(editor, cx, |editor| {
        !editor.busy && editor.published.is_some() && editor.picture.is_some()
    })
    .await?;
    let (kernel, project_id, document) = cx.update(|cx| {
        let editor = editor.read(cx);
        let published = editor.published.as_ref().unwrap();
        (
            editor.kernel.clone(),
            published.project.clone(),
            published.snapshot.doc_id,
        )
    });
    kernel
        .call(
            &project_id,
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["pair".into()],
                    add: false,
                },
            )
            .with_document(document),
        )
        .await
        .context("Selection service stopped")??;
    wait(editor, cx, |editor| {
        editor
            .published
            .as_ref()
            .is_some_and(|p| p.selection.layers() == ["pair"])
    })
    .await?;
    cx.update(|cx| {
        cx.global::<DispatchTrace>().commands.borrow_mut().clear();
        editor.update(cx, |editor, cx| editor.seek(4., cx));
    });
    dispatch(window, "cmd+shift+d", false, cx)?;
    wait(editor, cx, |editor| {
        !editor.busy
            && editor
                .published
                .as_ref()
                .is_some_and(|p| p.history.applied == 1)
    })
    .await?;
    cx.update(|cx| {
        let editor = editor.read(cx);
        let p = editor
            .published
            .as_ref()
            .context("No active group fixture")?;
        let layers =
            pm_kernel::model::list_layers(p.snapshot.root().context("Fixture lost root")?, None);
        let groups: Vec<_> = layers
            .iter()
            .filter(|layer| layer.kind == "group")
            .collect();
        let members: Vec<_> = groups
            .iter()
            .map(|group| {
                layers
                    .iter()
                    .filter(|layer| layer.group.as_deref() == Some(group.id.as_str()))
                    .count()
            })
            .collect();
        ensure!(
            groups.len() == 2 && members == [2, 2],
            "Expected two groups with two members apiece, got {members:?}"
        );
        let selected = p
            .selection
            .layers()
            .first()
            .context("No layer selected after split")?;
        ensure!(
            groups.iter().any(|layer| &layer.id == selected),
            "Selection is not a group"
        );
        ensure!(
            p.history.entries == 1 && p.history.undo_label.as_deref() == Some("Split"),
            "Unexpected history: {:?}",
            p.history
        );
        let trace = cx.global::<DispatchTrace>();
        let receipts = trace.commands.borrow();
        ensure!(
            receipts.len() == 1
                && receipts[0].name == "split"
                && receipts[0].args.is_empty()
                && receipts[0].token.is_some(),
            "Incorrect split receipt: {receipts:?}"
        );
        let errors = trace.panel_errors.borrow();
        ensure!(
            p.fault.is_none() && errors.is_empty(),
            "Editor reported errors: {:?}, {errors:?}",
            p.fault
        );
        Ok(())
    })
}
