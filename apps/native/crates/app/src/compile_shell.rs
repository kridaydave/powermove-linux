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

/// The product-surface boundaries deliberately outside this compile prefix.
/// These are compile-closure inventory entries, not hidden omissions: each one
/// either waits for its own convergence chunk or is capability-gated off here.
pub fn remaining_prefix_boundaries() -> &'static [&'static str] {
    &[
        "session macOS product impl blocks: viewer/panel/command behavior remains outside the Linux prefix",
        "builtins runtime execution: state compiles, runtime startup is not part of C26",
        "extensions execution: capability-gated refusal, inert project records preserved",
        "pro-media generation: state compiles, generation reports unimplemented until M3",
        "viewer/popout presentation: EngineHost/ViewerRuntime objects compile, no product surface binding",
        "generated panels/project library/store/pages: state shells only, product UI joins later",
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
            assert!(
                main.contains(&format!("mod {name};")) || main.contains(&format!("mod {name}")),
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
    fn extension_entries_round_trip_through_the_real_controller(cx: &mut TestAppContext) {
        use pm_kernel::project_io::{OpenOptions, SaveOptions, SaveTarget, open_project};
        let fixture = real_controller_fixture(cx);
        let manifest = pm_model::json::parse(
            r#"{"version":1,"entries":[{"id":"toy","name":"Toy","version":"1.0","author":"Example","source":"store","storeId":"store-toy","hash":null,"bytes":0,"items":[{"composition":"Main","layer":"L1","kind":"effect","definition":"toy.effect"}],"status":"unavailable"}]}"#,
        )
        .unwrap();
        let files =
            pm_model::json::parse(r#"{"toy":{"manifest.json":"eyJ0b3kiOiB0cnVlfQ=="}}"#).unwrap();
        let document = pm_model::json::parse(include_str!(
            "../../kernel/src/project_io/fixtures/main-document.json"
        ))
        .unwrap()
        .get("proj")
        .unwrap()
        .clone();
        let path = fixture.profile.join("extension-fixture.pmv");
        let mut store = pm_kernel::DocumentStore::new_untitled(document);
        let mut plan = store
            .prepare_save(
                SaveTarget::SaveAs {
                    path: path.clone(),
                    replace: true,
                },
                SaveOptions::default(),
            )
            .unwrap();
        plan.set_export_extension_bundle(Some(manifest.clone()), Some(files.clone()));
        store.finish_save(plan.run().unwrap()).unwrap();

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
