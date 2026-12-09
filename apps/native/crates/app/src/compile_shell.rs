//! Internal Linux compile shell (non-shipping).
//!
//! This harness is deliberately not a second editor and never delegates to
//! `linux::Editor`. It is the smallest controller-accessor boundary the
//! converged desktop modules compile against: named commands in, status/panel
//! data out. The modules in [`inventory`] are portable code or explicitly marked
//! non-shipping state shells compiled by the `linux-compile-shell` feature as
//! compile evidence, never a second product shell or shipping UI. The real
//! `session::Controller` type-checks and links inside this internal target.

use gpui::{AnyElement, App, Window};
use pm_shell::{Command, integration::Integration, layout::Rect};
use std::{cell::RefCell, rc::Rc};

/// Portable desktop modules compiled into this internal closure. `runtime`
/// names the C09 engine contract evidence below rather than a product caller:
/// shared caller modules still join in their own chunks.
pub fn inventory() -> &'static [&'static str] {
    &[
        "access",
        "after_open",
        "agent_commands",
        "alert",
        "builtins",
        "cloud_media",
        "colour",
        "command_matrix",
        "entry",
        "export_coordinator",
        "extensions",
        "first_run",
        "frame_facts",
        "generated_panel",
        "ghost",
        "lifecycle",
        "linked_sync",
        "media",
        "media_refresh",
        "pages",
        "panels",
        "play_range",
        "poster",
        "pro_media",
        "project_library",
        "raster_overrides",
        "render_frames",
        "rows",
        "runtime",
        "session",
        "shader_panel",
        "shuttle",
        "skimming",
        "store_window",
        "studio_panes",
        "surfaces/documents",
        "svg_source",
        "telemetry",
        "timeline_surface",
        "viewer2",
        "workspaces",
    ]
}

/// Compile-time proof of the seam types in the real controller's Linux
/// closure. If a concrete macOS engine or viewer type returns to these
/// fields, this function stops compiling.
pub fn controller_runtime_is_seamed(controller: &crate::session::Controller) {
    use pm_engine_service::runtime::{EngineHost, ViewerRuntime};
    let _: &std::sync::Arc<dyn EngineHost> = &controller.engine;
    let _: &Option<std::sync::Arc<dyn ViewerRuntime>> = &controller.viewer;
}

/// Compile-time proof that extension state in this closure is an inert
/// resource snapshot, not the macOS compat host.
pub fn extensions_are_capability_gated(extensions: &crate::extensions::Extensions) {
    let _: &std::sync::Arc<pm_engine_service::resources::ResourceSnapshot> = &extensions.resources;
    assert!(!crate::extensions::hosting_available());
}

/// Compiler-resolved references to the Linux compile-closure modules. Unlike
/// the string inventory, this fails to compile when a listed module is absent
/// or falls out of the crate graph.
pub fn closure_module_references() -> usize {
    let media_objects: fn(&std::path::Path) -> std::path::PathBuf = crate::media::objects_dir;
    let format_facts: fn([f64; 2], f64) -> String = crate::panels::format_facts;
    let render_frames_install: fn() = crate::render_frames::install;
    media_objects as usize
        + format_facts as usize
        + render_frames_install as usize
        + std::mem::size_of::<crate::access::Access>()
        + std::mem::size_of::<crate::alert::Alert<bool>>()
        + std::mem::size_of::<crate::builtins::Host>()
        + std::mem::size_of::<crate::cloud_media::State>()
        + std::mem::size_of::<crate::colour::Scopes>()
        + std::mem::size_of::<crate::entry::Pending>()
        + std::mem::size_of::<crate::extensions::Extensions>()
        + std::mem::size_of::<crate::first_run::Flow>()
        + std::mem::size_of::<crate::generated_panel::WorkspaceJson>()
        + std::mem::size_of::<crate::lifecycle::Intent>()
        + std::mem::size_of::<crate::linked_sync::Sync>()
        + std::mem::size_of::<crate::media_refresh::Refresh>()
        + std::mem::size_of::<crate::pages::Pages>()
        + std::mem::size_of::<crate::poster::StillWatch>()
        + std::mem::size_of::<crate::pro_media::ProMedia>()
        + std::mem::size_of::<crate::project_library::ProjectLibrary>()
        + std::mem::size_of::<crate::raster_overrides::OverrideWindows>()
        + std::mem::size_of::<crate::shader_panel::State>()
        + std::mem::size_of::<crate::store_window::StoreWindow>()
        + std::mem::size_of::<crate::studio_panes::Pane>()
        + std::mem::size_of::<crate::surfaces::documents::Action>()
        + std::mem::size_of::<crate::svg_source::Watch>()
        + std::mem::size_of::<crate::telemetry::Opening>()
        + std::mem::size_of::<crate::viewer2::Popout>()
        + std::mem::size_of::<crate::workspaces::Cache>()
}

/// Non-test linkage proof for the real controller and its shell bridge. The
/// addresses keep their codegen units reachable in the feature-gated binary
/// without constructing a window or starting product behavior.
pub fn real_controller_linkage() -> bool {
    type Controller = crate::session::Controller;
    fn bridge_factory(entity: gpui::Entity<Controller>) -> Rc<dyn Integration> {
        Rc::new(crate::session::Bridge(entity))
    }
    let constructor: fn(
        pm_kernel::KernelHandle,
        std::sync::Arc<dyn pm_engine_service::runtime::EngineHost>,
        std::path::PathBuf,
        Option<std::path::PathBuf>,
        std::sync::Arc<crate::mcp::Host>,
        Rc<RefCell<pm_shell::Host>>,
        &mut gpui::Context<Controller>,
    ) -> Controller = Controller::new;
    let open: fn(&mut Controller, &str, pm_kernel::session::SessionSource) -> Result<(), String> =
        Controller::compile_open;
    let save: fn(&mut Controller) -> Result<(), String> = Controller::compile_save;
    let close: fn(&mut Controller) -> Result<(), String> = Controller::compile_close;
    let bridge: fn(gpui::Entity<Controller>) -> Rc<dyn Integration> = bridge_factory;
    let workspace_panel = crate::workspaces::panel;
    let addresses = [
        constructor as usize,
        open as usize,
        save as usize,
        close as usize,
        bridge as usize,
        Controller::checked_commands as usize,
        Controller::unavailable_commands as usize,
        workspace_panel as usize,
    ];
    std::hint::black_box(addresses)
        .into_iter()
        .all(|address| address != 0)
}

/// The product-surface boundaries deliberately outside this compile prefix.
/// These are compile-closure inventory entries, not hidden omissions: each one
/// either waits for its own convergence chunk or is capability-gated off here.
pub fn remaining_prefix_boundaries() -> &'static [&'static str] {
    &[
        "session macOS product impl blocks: the large impl at session.rs still calls missing Controller methods apply_viewer_options, rebuild_popout_viewer, request_close, running, tick_builtins, update_builtins, transport, step_zoom, viewer_action and shell_window_id",
        "session cross-window waiting: tell_front_waiting stays macOS-only because linux_compile::entry has no Entries registry/editors() and Controller::note is still product-shell behavior",
        "session playback status: ViewerRuntime::ViewerStatus has no presented-frame counter, so Linux status_trailing reports format facts without measured preview fps",
        "builtins runtime execution: linux_compile::builtins::Host lacks runtime/timeline/views/gizmos and Controller::tick_builtins/update_builtins/drain_builtins",
        "extensions execution: capability-gated refusal, inert project records preserved",
        "pro-media generation: state compiles, generation reports unimplemented until M3",
        "viewer/popout presentation: Bridge::panel returns None and product binding is blocked on apply_viewer_options/rebuild_popout_viewer plus a Linux ViewerRequest surface owner",
        "generated panels/project library/store/pages: linux_compile state shells remain; real modules are blocked on store_window::Services, v4_native, generated_panel host functions and project-library windows",
        "first-run flow: planning types compile, platform drive/presentation joins later",
        "media refresh/render cache workers: state shells only, workers join with viewer/media chunks",
        "studio panes/native control/window lifecycle: platform-native objects remain outside Linux",
    ]
}

/// Compile evidence that the neutral C09 runtime contract is inside this
/// closure without GPUI or a platform window object.
pub fn runtime_contract_compiled() -> bool {
    use pm_engine_service::runtime::{NullViewerSurface, ViewerCapabilities, ViewerSurfaceHandle};
    fn surface_handle<T: pm_engine_service::runtime::ViewerFrameSink + ?Sized>(surface: &T) {
        let _ = surface.as_any();
    }
    let surface: ViewerSurfaceHandle = std::sync::Arc::new(NullViewerSurface);
    surface_handle(&*surface);
    ViewerCapabilities::default() == ViewerCapabilities::default()
}

/// The narrow controller surface the compile shell uses. A real controller
/// implements named accessors/commands; this trait never exposes the legacy
/// Linux editor's mutable state.
pub trait CompileController {
    fn command(&mut self, name: &str, args: &[serde_json::Value]) -> bool;
    fn status(&self) -> String;
    fn drop_paths(&mut self, paths: &[std::path::PathBuf]);
}

/// Harness implementation of [`Integration`]. The shell boundary remains the
/// real one, so command-dispatch evidence transfers to the converged shell.
pub struct Harness<C: CompileController> {
    controller: Rc<RefCell<C>>,
}

impl<C: CompileController> Harness<C> {
    pub fn new(controller: Rc<RefCell<C>>) -> Self {
        Self { controller }
    }
}

impl<C: CompileController + 'static> Integration for Harness<C> {
    fn observe(&self, _: &mut gpui::Context<pm_shell::view::Editor>) {}

    fn command(&self, command: &Command, _: &mut Window, _: &mut App) -> bool {
        self.controller
            .borrow_mut()
            .command(&command.name, &command.args)
    }

    fn panel(&self, id: &str, bounds: Rect, _: &mut Window, _: &mut App) -> Option<AnyElement> {
        if id != "compile-shell" {
            return None;
        }
        let tokens = pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default());
        Some(crate::ghost::body(
            "compile-shell",
            bounds,
            None,
            None,
            &tokens,
        ))
    }

    fn project_id(&self, _: &App) -> Option<String> {
        Some("linux-compile-shell".into())
    }

    fn status(&self, _: &App) -> String {
        self.controller.borrow().status()
    }

    fn drop_paths(&self, paths: Vec<std::path::PathBuf>, _: &mut App) {
        self.controller.borrow_mut().drop_paths(&paths);
    }
}

/// A probe controller for tests and for the first harness milestone. It is
/// not a product controller; it records exactly what the seam delivered.
pub struct ProbeController {
    pub commands: Vec<String>,
    pub drops: Vec<std::path::PathBuf>,
    facts: crate::frame_facts::FrameFacts,
}

impl Default for ProbeController {
    fn default() -> Self {
        Self {
            commands: Vec::new(),
            drops: Vec::new(),
            facts: crate::frame_facts::FrameFacts::default(),
        }
    }
}

impl CompileController for ProbeController {
    fn command(&mut self, name: &str, _: &[serde_json::Value]) -> bool {
        if name != "compileShell.ping" {
            return false;
        }
        self.commands.push(name.into());
        true
    }

    fn status(&self) -> String {
        let playback = self
            .facts
            .playback_state(false, 0, std::time::Instant::now());
        format!(
            "compile shell · {} · rows inline ≤ {} · runtime {}",
            playback,
            crate::rows::INLINE_LAYERS,
            runtime_contract_compiled()
        )
    }

    fn drop_paths(&mut self, paths: &[std::path::PathBuf]) {
        self.drops.extend(paths.iter().cloned());
    }
}

pub fn probe() -> (Rc<dyn Integration>, Rc<RefCell<ProbeController>>) {
    let controller = Rc::new(RefCell::new(ProbeController::default()));
    (
        Rc::new(Harness::new(controller.clone())) as Rc<dyn Integration>,
        controller,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{EmptyView, TestAppContext, prelude::*};

    #[test]
    fn inventory_names_the_real_controller_compile_closure() {
        let names = inventory();
        for required in [
            "session",
            "export_coordinator",
            "extensions",
            "pro_media",
            "viewer2",
            "workspaces",
            "surfaces/documents",
        ] {
            assert!(names.contains(&required), "missing {required}");
        }
        assert!(runtime_contract_compiled());
        assert!(closure_module_references() != 0);
        assert!(real_controller_linkage());
        assert!(
            remaining_prefix_boundaries()
                .iter()
                .any(|entry| entry.contains("session macOS product impl"))
        );
        assert!(
            remaining_prefix_boundaries()
                .iter()
                .any(|entry| entry.contains("extensions execution"))
        );
        let main = include_str!("main.rs");
        for name in names.iter().copied().filter(|name| !name.contains('/')) {
            if matches!(name, "runtime") {
                continue;
            }
            let declaration = format!("mod {name};");
            assert!(
                main.lines().any(|line| line.trim() == declaration),
                "inventory entry {name} is not a crate module"
            );
        }
    }

    #[test]
    fn inventory_sources_have_no_macos_hosting_types() {
        fn sources(dir: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, files);
                } else if path.extension() == Some(std::ffi::OsStr::new("rs")) {
                    files.push(path);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/linux_compile");
        let mut files = Vec::new();
        sources(&root, &mut files);
        files.sort();
        assert!(files.len() >= 20, "inventory should scan every shim source");
        for source in files.iter().map(|path| {
            std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{path:?}: {err}"))
        }) {
            for forbidden in [
                "objc2",
                "MainThreadMarker",
                "MacDomHost",
                "pm_compat_runner",
                "gpui_macos",
                "objc2_app_kit",
            ] {
                assert!(
                    !source.contains(forbidden),
                    "macOS-only type reference: {forbidden}"
                );
            }
        }
        let target = match std::env::consts::ARCH {
            "x86_64" => "x86_64-unknown-linux-gnu",
            "aarch64" => "aarch64-unknown-linux-gnu",
            arch => panic!("unsupported Linux test architecture: {arch}"),
        };
        let tree = std::process::Command::new(env!("CARGO"))
            .args([
                "tree",
                "--locked",
                "--target",
                target,
                "--features",
                "linux-compile-shell",
                "--edges",
                "normal",
                "-p",
                "pm-native-app",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        assert!(
            tree.status.success(),
            "cargo tree failed: {}",
            String::from_utf8_lossy(&tree.stderr)
        );
        let tree = String::from_utf8(tree.stdout).unwrap();
        for forbidden in [
            "objc2",
            "gpui_ce_macos",
            "gpui-macos",
            "gpui_macos",
            "pm-compat-runner",
            "pm_compat_runner",
        ] {
            assert!(
                !tree.contains(forbidden),
                "macOS hosting crate in the Linux dependency graph: {forbidden}"
            );
        }
        let session = include_str!("session.rs");
        assert!(session.contains("Arc<dyn EngineHost>"));
        assert!(session.contains("Arc<dyn ViewerRuntime>"));
        assert!(session.contains("#[cfg(target_os = \"macos\")]"));
    }

    struct CompileEngine;

    impl pm_engine_service::runtime::EngineHost for CompileEngine {
        fn notifications(&self) -> async_channel::Receiver<()> {
            let (_sender, receiver) = async_channel::unbounded();
            receiver
        }

        fn open_viewer_fed(
            &self,
            _request: pm_engine_service::runtime::ViewerRequest,
            _feed: pm_engine_service::resources::ResourceFeed,
        ) -> anyhow::Result<(
            pm_engine_service::runtime::ViewerId,
            std::sync::Arc<dyn pm_engine_service::runtime::ViewerRuntime>,
        )> {
            anyhow::bail!("compile-shell test engine has no viewer")
        }

        fn replace_viewer_fed(
            &self,
            _old: pm_engine_service::runtime::ViewerId,
            _request: pm_engine_service::runtime::ViewerRequest,
            _feed: pm_engine_service::resources::ResourceFeed,
        ) -> anyhow::Result<(
            pm_engine_service::runtime::ViewerId,
            std::sync::Arc<dyn pm_engine_service::runtime::ViewerRuntime>,
        )> {
            anyhow::bail!("compile-shell test engine has no viewer")
        }

        fn memory_usage(&self) -> pm_engine_service::memory::CacheUsage {
            Default::default()
        }

        fn export_activity(&self) -> pm_engine_service::runtime::ExportActivity {
            Default::default()
        }
    }

    struct RealControllerFixture {
        entity: gpui::Entity<crate::session::Controller>,
        integration: Rc<dyn Integration>,
        window: gpui::WindowHandle<pm_shell::view::Editor>,
        kernel: pm_kernel::KernelHandle,
        profile: std::path::PathBuf,
        _actor: pm_kernel::KernelActor,
        _temp: tempfile::TempDir,
    }

    fn write_fixture_project(
        path: &std::path::Path,
        extensions: Option<(pm_model::Value, pm_model::Value)>,
    ) {
        use pm_kernel::project_io::{SaveOptions, SaveTarget};
        let document = pm_model::json::parse(include_str!(
            "../../kernel/src/project_io/fixtures/main-document.json"
        ))
        .unwrap()
        .get("proj")
        .unwrap()
        .clone();
        let mut store = pm_kernel::DocumentStore::new_untitled(document);
        let mut plan = store
            .prepare_save(
                SaveTarget::SaveAs {
                    path: path.to_path_buf(),
                    replace: true,
                },
                SaveOptions::default(),
            )
            .unwrap();
        if let Some((manifest, files)) = extensions {
            plan.set_export_extension_bundle(Some(manifest), Some(files));
        }
        store.finish_save(plan.run().unwrap()).unwrap();
    }

    fn real_controller_fixture(cx: &mut TestAppContext) -> RealControllerFixture {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let config = pm_kernel::KernelConfig {
            journal_root: Some(profile.join("journals")),
            backup_root: Some(profile.join("backups")),
            lock_root: Some(profile.join("locks")),
            ..Default::default()
        };
        let actor = pm_kernel::KernelActor::spawn(config);
        let kernel = actor.handle();
        let mcp = pm_mcp::app_host::Host::new(kernel.clone(), profile.clone());
        let entity_slot = Rc::new(RefCell::new(None));
        let integration_slot = Rc::new(RefCell::new(None));
        let window = cx.update(|cx| {
            let entity_slot = entity_slot.clone();
            let integration_slot = integration_slot.clone();
            let kernel = kernel.clone();
            let profile = profile.clone();
            pm_shell::linux::open_integrated(
                gpui::WindowOptions::default(),
                move |host, _, cx| {
                    let entity = cx.new(|cx| {
                        crate::session::Controller::new(
                            kernel.clone(),
                            std::sync::Arc::new(CompileEngine),
                            profile.clone(),
                            None,
                            mcp.clone(),
                            host,
                            cx,
                        )
                    });
                    *entity_slot.borrow_mut() = Some(entity.clone());
                    let bridge = Rc::new(crate::session::Bridge(entity)) as Rc<dyn Integration>;
                    *integration_slot.borrow_mut() = Some(bridge.clone());
                    bridge
                },
                cx,
            )
            .unwrap()
        });
        cx.run_until_parked();
        RealControllerFixture {
            entity: entity_slot.borrow().clone().unwrap(),
            integration: integration_slot.borrow().clone().unwrap(),
            window,
            kernel,
            profile,
            _actor: actor,
            _temp: temp,
        }
    }

    #[gpui::test]
    fn the_real_controller_dispatches_an_integration_command(cx: &mut TestAppContext) {
        let fixture = real_controller_fixture(cx);
        let integration = fixture.integration.clone();
        let accepted = fixture
            .window
            .update(cx, |_, window, cx| {
                integration.command(
                    &Command {
                        name: "compileShell.ping".into(),
                        args: vec![],
                        token: None,
                    },
                    window,
                    cx,
                )
            })
            .unwrap();
        assert!(accepted);
        let message = cx.update(|cx| fixture.entity.read(cx).message.clone());
        assert_eq!(message, "compile shell ping");
        cx.update(|cx| controller_runtime_is_seamed(fixture.entity.read(cx)));
        cx.update(|cx| extensions_are_capability_gated(&fixture.entity.read(cx).extensions));
    }

    #[gpui::test]
    fn bridge_undo_and_redo_reach_the_kernel_and_republication(cx: &mut TestAppContext) {
        use pm_kernel::{Call, Caller, CompCommand, Request};
        fn published_width(published: &pm_kernel::Published) -> f64 {
            let root = published.snapshot.root().unwrap();
            let comp =
                pm_kernel::model::comp_node(root, Some(&published.snapshot.render_comp())).unwrap();
            comp.get("w").and_then(crate::node_number).unwrap()
        }
        fn width(controller: &crate::session::Controller) -> f64 {
            published_width(controller.published.as_ref().unwrap())
        }

        let fixture = real_controller_fixture(cx);
        let path = fixture.profile.join("undo-fixture.pmv");
        write_fixture_project(&path, None);
        fixture.entity.update(cx, |controller, _| {
            controller
                .compile_open(
                    "compile-shell-undo",
                    pm_kernel::session::SessionSource::File(path.clone()),
                )
                .unwrap();
        });
        let session = cx.update(|cx| fixture.entity.read(cx).session.clone().unwrap());
        assert_eq!(cx.update(|cx| width(fixture.entity.read(cx))), 1920.);
        let unavailable = cx.update(|cx| fixture.entity.read(cx).unavailable_commands());
        for command in ["undo", "contextUndo", "redo", "contextRedo"] {
            assert!(
                unavailable.contains(command),
                "{command} should start disabled"
            );
        }
        let integration = fixture.integration.clone();
        let rejected = fixture
            .window
            .update(cx, |_, window, cx| {
                integration.command(
                    &Command {
                        name: "undo".into(),
                        args: vec![],
                        token: None,
                    },
                    window,
                    cx,
                )
            })
            .unwrap();
        assert!(!rejected);

        let edit = Request::new(
            Caller::native(),
            Call::Transact {
                label: Some("Width".into()),
                body: vec![
                    CompCommand::Set {
                        patch: Box::new(pm_kernel::commands::comps::CompPatch {
                            width: Some(640.),
                            ..Default::default()
                        }),
                    }
                    .into(),
                ]
                .into(),
                expected_revision: None,
            },
        );
        fixture
            .kernel
            .call_blocking(&session.project, edit)
            .unwrap();
        let kernel_width = published_width(&fixture.kernel.published(&session.project).unwrap());
        assert_eq!(kernel_width, 640.);
        let unavailable = cx.update(|cx| fixture.entity.read(cx).unavailable_commands());
        assert!(!unavailable.contains("undo"));
        assert!(unavailable.contains("redo"));

        let accepted = fixture
            .window
            .update(cx, |_, window, cx| {
                integration.command(
                    &Command {
                        name: "undo".into(),
                        args: vec![],
                        token: None,
                    },
                    window,
                    cx,
                )
            })
            .unwrap();
        assert!(accepted);
        fixture.kernel.sync().wait().unwrap();
        cx.run_until_parked();

        let kernel = fixture.kernel.published(&session.project).unwrap();
        assert_eq!(published_width(&kernel), 1920.);
        let (controller_width, controller_revision) = cx.update(|cx| {
            let controller = fixture.entity.read(cx);
            (
                width(controller),
                controller.published.as_ref().unwrap().revision(),
            )
        });
        assert_eq!(controller_width, 1920.);
        assert_eq!(controller_revision, kernel.revision());
        let unavailable = cx.update(|cx| fixture.entity.read(cx).unavailable_commands());
        assert!(!unavailable.contains("redo"));
        let accepted = fixture
            .window
            .update(cx, |_, window, cx| {
                integration.command(
                    &Command {
                        name: "redo".into(),
                        args: vec![],
                        token: None,
                    },
                    window,
                    cx,
                )
            })
            .unwrap();
        assert!(accepted);
        fixture.kernel.sync().wait().unwrap();
        cx.run_until_parked();
        let kernel = fixture.kernel.published(&session.project).unwrap();
        assert_eq!(published_width(&kernel), 640.);
    }

    #[gpui::test]
    fn extension_entries_round_trip_through_the_real_controller(cx: &mut TestAppContext) {
        use pm_kernel::project_io::{OpenOptions, open_project};
        let fixture = real_controller_fixture(cx);
        let manifest = pm_model::json::parse(
            r#"{"version":1,"entries":[{"id":"toy","name":"Toy","version":"1.0","author":"Example","source":"store","storeId":"store-toy","hash":null,"bytes":0,"items":[{"composition":"Main","layer":"L1","kind":"effect","definition":"toy.effect"}],"status":"unavailable"}]}"#,
        )
        .unwrap();
        let files =
            pm_model::json::parse(r#"{"toy":{"manifest.json":"eyJ0b3kiOiB0cnVlfQ=="}}"#).unwrap();
        let path = fixture.profile.join("extension-fixture.pmv");
        write_fixture_project(&path, Some((manifest.clone(), files.clone())));

        fixture.entity.update(cx, |controller, _| {
            controller
                .compile_open(
                    "compile-shell-extensions",
                    pm_kernel::session::SessionSource::File(path.clone()),
                )
                .unwrap();
        });
        let project = cx.update(|cx| {
            fixture
                .entity
                .read(cx)
                .session
                .as_ref()
                .map(|s| s.project.clone())
        });
        assert_eq!(project.as_deref(), Some("compile-shell-extensions"));
        fixture
            .entity
            .update(cx, |controller, _| controller.compile_save().unwrap());
        let saved = open_project(&path, OpenOptions::default()).unwrap();
        assert_eq!(
            saved.file.envelope.extra.get("extensions/manifest"),
            Some(&manifest)
        );
        assert_eq!(
            saved.file.envelope.extra.get("extensions/files"),
            Some(&files)
        );

        fixture
            .entity
            .update(cx, |controller, _| controller.compile_close().unwrap());
        fixture.entity.update(cx, |controller, _| {
            controller
                .compile_open(
                    "compile-shell-extensions-reopen",
                    pm_kernel::session::SessionSource::File(path.clone()),
                )
                .unwrap();
        });
        assert!(cx.update(|cx| fixture.entity.read(cx).published.is_some()));
    }

    #[gpui::test]
    fn workspace_writes_are_read_from_the_latest_publication(cx: &mut TestAppContext) {
        let fixture = real_controller_fixture(cx);
        let path = fixture.profile.join("workspace-fixture.pmv");
        write_fixture_project(&path, None);
        fixture.entity.update(cx, |controller, _| {
            controller
                .compile_open(
                    "compile-shell-workspaces",
                    pm_kernel::session::SessionSource::File(path.clone()),
                )
                .unwrap();
        });
        let before = cx.update(|cx| {
            fixture
                .entity
                .read(cx)
                .workspace_store()
                .project
                .clone()
                .unwrap()
        });
        let mut after = before.clone();
        after["id"] = "ws-compile-shell".into();
        after["name"] = "Compile Shell".into();
        cx.update(|cx| {
            fixture
                .entity
                .read(cx)
                .write_workspace(pm_shell::workspace::Write::Active {
                    before,
                    after: after.clone(),
                });
        });
        fixture.kernel.sync().wait().unwrap();
        cx.run_until_parked();
        let project = cx.update(|cx| fixture.entity.read(cx).workspace_store().project.clone());
        assert_eq!(
            project
                .as_ref()
                .and_then(|w| w.get("id"))
                .and_then(|id| id.as_str()),
            Some("ws-compile-shell")
        );
        fixture
            .entity
            .update(cx, |controller, _| controller.compile_close().unwrap());
    }

    #[gpui::test]
    fn compile_open_refuses_recovery_without_replaying_it(cx: &mut TestAppContext) {
        use pm_kernel::{Call, Caller, CompCommand, Request};
        let fixture = real_controller_fixture(cx);
        let path = fixture.profile.join("recovery-fixture.pmv");
        write_fixture_project(&path, None);
        fixture.entity.update(cx, |controller, _| {
            controller
                .compile_open(
                    "compile-shell-recovery",
                    pm_kernel::session::SessionSource::File(path.clone()),
                )
                .unwrap();
        });
        let session = cx.update(|cx| fixture.entity.read(cx).session.clone().unwrap());
        let request = Request::new(
            Caller::native(),
            Call::Transact {
                label: Some("Width".into()),
                body: vec![
                    CompCommand::Set {
                        patch: Box::new(pm_kernel::commands::comps::CompPatch {
                            width: Some(640.),
                            ..Default::default()
                        }),
                    }
                    .into(),
                ]
                .into(),
                expected_revision: None,
            },
        );
        fixture
            .kernel
            .call_blocking(&session.project, request)
            .unwrap();
        let closed = fixture
            .kernel
            .shell(pm_kernel::session::ShellCall::DeferClose(session))
            .wait()
            .unwrap()
            .unwrap();
        assert!(matches!(
            closed,
            pm_kernel::session::ShellReply::Closed { .. }
        ));
        fixture.entity.update(cx, |controller, _| {
            controller.session = None;
            controller.published = None;
        });
        let outcome = fixture.entity.update(cx, |controller, _| {
            controller.compile_open(
                "compile-shell-recovery",
                pm_kernel::session::SessionSource::File(path.clone()),
            )
        });
        assert_eq!(
            outcome.err().as_deref(),
            Some("recovery requires a product shell decision")
        );
        assert!(cx.update(|cx| fixture.entity.read(cx).session.is_none()));
    }

    #[gpui::test]
    fn an_integration_command_reaches_the_compile_shell_controller(cx: &mut TestAppContext) {
        let (integration, controller) = probe();
        let window = cx.add_window(|_, _| EmptyView);
        let accepted = window
            .update(cx, |_, window, cx| {
                integration.command(
                    &Command {
                        name: "compileShell.ping".into(),
                        args: vec![],
                        token: None,
                    },
                    window,
                    cx,
                )
            })
            .unwrap();
        assert!(accepted);
        assert_eq!(
            controller.borrow().commands.as_slice(),
            ["compileShell.ping"]
        );
    }
}
