# Linux port plan

This repository ports [Powermove](https://github.com/iterative-computer/powermove)
from macOS to Linux. This file records what is true on `main` today, the
convergence direction for the remaining port, and the chunks into which that
work splits. Build and run steps are in [native/linux.md](native/linux.md).

Validation has used x86_64 Linux in Wayland and X11/Xwayland sessions, including
a hybrid machine with an NVIDIA laptop GPU on the proprietary driver and an AMD
integrated GPU on Mesa RADV. Treat hardware measurements as examples from that
validation hardware, not as guarantees.

## Direction: converge on the macOS architecture

Linux currently runs a narrow alternate shell: `apps/native/crates/app/src/main.rs`
enters `linux::entry::run()`, whose editor state is centred on `linux.rs` and
`linux/*.rs`. macOS compiles `desktop_modules.rs` (about 150 feature modules)
and runs the product through `session::Controller`. The Linux shell is useful
working software, but continuing to clone features into it would duplicate most
of the product logic a second time.

A first-pass portability census of the production desktop modules classifies
28 modules as portable, 86 as portable behind seams, 14 as having load-bearing
AppKit dependencies, and 6 as not literally applicable to Linux. By direct
production-file lines, about 90% is portable or seam-portable. The coupling is
broad but concentrated in a small set of host contracts: window identity and
modal ownership, sheets and alerts, platform IO, native text and controls,
viewer presentation, file drops, accessibility, secrets and notifications.
`NSWindow`-as-shell-identity alone appears 118 times across 31 modules in the
census.

The remaining port should therefore proceed strangler-style:

1. Define Linux implementations of the shared seams rather than rewriting each
   feature independently: `ShellWindow`/`ModalHost`, `AlertHost`, `SheetHost`,
   `PlatformIo`, `TextInput`, `NativeControl`/`NativeMenu`, `ViewerSurface`,
   `FileDrop`, accessibility, `SecretStore` and notifications.
2. Compile the shared/macOS product modules on Linux through those seams,
   replacing `session::Controller` coupling only where a genuine platform
   difference remains.
3. Keep the current Linux shell working until the converged path covers it;
   much of `linux/*.rs` should become seam implementation rather than being
   discarded.
4. Treat extension hosting separately. It depends on a Linux webview and
   containment decision and is the largest uncertainty outside this estimate.

The convergence design is [native/linux-convergence.md](native/linux-convergence.md).
Its ordered chunks C01–C28 are the detailed execution order: C01–C09 build the
seams (sheets, platform IO, text input, controls/menus, windows, bootstrap,
engine runtime), C10–C25 converge the feature chunks below, C26–C27 cut Linux
over to `session::Controller`, and C28 covers the GPU-heavy Wave 3 work.

## Status table

### Landed

| Chunk | Current truth |
| --- | --- |
| A1 | `pm-shell` and `pm-builtins` Linux test parity landed. |
| A2 | Timeline, viewer-chrome and Linux-enabled engine-service targets landed. |
| A3 | The Linux desktop driver and current pinned acceptance coverage landed; expanding the blocked inventory remains open. |
| A4 | Shape/pen tools, canvas text/IME, rulers, grid, guides, safe areas, fixed and measured Auto preview quality, and shared colour popovers for wells/gradient stops landed. |
| A5 | Media drops, thumbnails, shared layer-command routing, paste ownership/generation invalidation, poster publication and in-process layer/keyframe clipboard are in `main`. |
| A6 | Properties scrolling, number scrubbing and kernel-backed workspace persistence landed. |
| A7 | Export panel queueing, formats, overwrite archiving, progress and cancellation landed. |
| A8 | Single-instance routing, multiwindow projects, dirty close/quit, session restore, symlink/trailing-slash handling, attachment retry and quit rechecks are in `main`. |
| A9 | Atomic Linux saves, recovery, the journal-barrier race fix, backup-retention hardening and explicit legacy leftover recovery are in `main`. |
| B1 | XDG locations, Secret Service credentials and runtime-owned provider sign-in landed. |
| B2 | Desktop, MIME, AppStream and icon integration landed. |
| B3 | Tarball/AppImage packaging landed; an initial Flatpak manifest and Native Linux CI workflow are also in `main`. |
| B5 | Linux Settings exposes provider rows, provider-key commands route to a secure prompt, and failure rows are covered; residual secret-memory hardening is noted below. |
| B6 | `--powermove-mcp` stdio, adaptive headless/GUI handoff, grant enforcement and Linux agent-client registration are in `main`. |
| B7 | Managed Codex 0.169.0 and Claude 2.1.280 runtime installation landed for Linux x86_64/aarch64 with exact npm/SRI verification. |
| C3 | Persistent Vulkan pipeline and translated-shader caches landed. |
| C5 | Software decode by default, explicit VA-API/NVDEC decode, probed NVENC/VA-API encode and all five probe-hardening items landed. |
| S3 | Timeline/Playback/Window command routing landed: shuttle J/K/L, skimming, loop playback, work-area commands, edge/event navigation and truthful disabled tab rows. |
| Kernel/test-red fixes | The recent upgrade/recovery/journal, untouched-save, fixture-transform and coarse-timestamp fixes are in `main`; this does not mean every kernel target is green. |

### Open or partial

| Chunk | Status | Where it continues |
| --- | --- | --- |
| A3 expansion | Open | Keep reducing the blocked acceptance inventory without regressing passing cases. |
| A4 remainder | Partial | Channel modes and popout/viewer follow-ups are S5/Wave 0; 3D picking is M10. |
| A5 remainder | Partial | Cross-process structured paste, real IME validation and pointer-driven input QA remain open. |
| B3 remainder | Partial | Flatpak/CI are contributor lanes; publishing, update channels and updater policy are M11. |
| B4 | Open, contributor | The capture crate exists but no application wiring calls it. |
| C1 | Measured, still open | The relaxed Linux audio deadline stays; see the measured outcome below. |
| C2 | Open, reproduction-dependent | The old NVIDIA driver crash remains unreproduced. |
| C4 | Open | Split into M5 scopes and M6 HDR output. |
| C6 | Open again in part | The bulk rustfmt PRs landed, but `main` currently fails the native fmt check in 30 files; engine fmt passes. No workspace-wide strict clippy gate exists. |
| C7 | Open | Split into M3 proxy/optimized media and M4 disk render/background cache. |
| C8 | Open, contributor | Test-red fixes landed, but NVIDIA source-storage precision is not root-caused. |
| C9 | Open, contributor | Per-call measurement and a random-seek repro landed; the stall is not root-caused. |
| D | Open | Simple-editor removal and continuing upstream parity remain. |

B5/B6 core functionality is landed, but shared hardening remains:
- X11 wire/INCR clipboard buffers still use plain bytes; the app-owned Wayland clipboard shortcut bypasses the bounded secure read; pending XIM callbacks can still reach a password window.
- Claude registration performs its CLI exchange before checking exact launch arguments; registration ownership depends on configuration shape and Codex TOML rewriting can normalize blank lines.
- Provider-run grant tokens remain visible in process arguments; MCP server authentication remains shared-owner rather than an OS peer-credential check.

## Test facts and limits on main

- Native Linux CI runs `pm-shell`, `pm-builtins`, timeline/viewer chrome,
  `pm-promedia` disk, `pm-studio3d-engine` compositor, engine-service, `pm-render`,
  `pm-media`, `pm-export` and `pm-kernel` suites on Ubuntu with lavapipe. Kernel uses
  `--no-fail-fast`, so one failing target does not hide later target results; a green
  job covers the configured, non-ignored tests in those suites.
- `pm-kernel` has extensive save/crash recovery coverage on Linux, including
  tmpfs and ext4 coverage from the original port validation. Loaded journal
  soaking across additional filesystems remains useful validation, not a reason
  to weaken atomic-save requirements.
- `cargo +1.96.1 fmt --manifest-path engine/Cargo.toml --all -- --check` passes
  on current `main`; the corresponding native command fails with diffs in 30
  files. Strict clippy is enforced by some crate-level scripts, but there is no
  workspace-wide strict clippy gate to cite as a clean baseline.
- `cargo test --workspace --no-run` for the native workspace is still not a
  supported wide gate: workspace membership includes macOS-only spike targets and
  heavyweight V8/runtime targets. Use the documented Linux target set instead.
- Real fcitx/ibus composition, pointer-driven file-manager drag-and-drop,
  pointer docking/layout flows and mouse text selection still need manual or
  newly automated coverage. Do not use keyboard/pointer injection on someone's
  live desktop; automated feature proof should use command dispatch, headless
  GPUI, kernel assertions, fake panel runtimes or offscreen rendering.
- macOS was not compiled in the Linux validation environment because no Apple
  SDK was present. Linux changes are expected to be cfg-gated, but macOS CI or
  a macOS build must verify them.

## Wave 0 — finish or reconcile work already in flight

Wave 0 is not new feature work. It reconciles in-flight code and this plan rewrite before Wave 1 starts.

### W0-A4F — viewer channel modes follow-up

- **Goal:** reconcile the viewer follow-up branch with the measured Auto quality
  implementation already in `main`, then finish channel display modes without
  regressing playback quality measurement.
- **Start:** `apps/native/crates/app/src/linux/viewer.rs`,
  `apps/native/crates/engine-service/src/linux_viewer.rs`,
  `apps/native/crates/app/src/viewer2.rs` and `apps/native/crates/app/src/colour.rs`.
- **Done:** RGB/R/G/B/A/alpha-overlay/range-overlay behavior is covered by fixture
  or offscreen pixel tests where practical, and measured Auto quality still reports
  the scale the viewer actually draws. This chunk needs GPU validation.

## Wave 1 — convergence foundation and command/editing parity

P1, the first-pass portability census, is complete enough to set the direction
above. Treat it as living research input: each chunk should refresh the rows for
the modules it touches rather than redoing the census as a separate coding lane.

### F0 — convergence seams and migration design

Status: design landed in [native/linux-convergence.md](native/linux-convergence.md);
implementation proceeds as its chunks C01–C09.

- **Goal:** write the seam contracts and migration sequence that let macOS product
  modules compile on Linux without a second product shell.
- **Start:** `apps/native/crates/app/src/desktop_modules.rs`,
  `apps/native/crates/app/src/session.rs`, `apps/native/crates/app/src/linux.rs`,
  `apps/native/crates/app/src/linux/workspace.rs`,
  `apps/native/crates/shell/src/linux/host.rs` and [native/linux-convergence.md](native/linux-convergence.md).
- **Done:** the design names each seam, Linux implementation, first modules, cfg
  boundaries, test strategy, the Linux engine adapter needed by `session::Controller`,
  and the extension-capability gate; one thin shared module compiles as proof without
  breaking the existing shell.

### S1 — Project panel action parity

- **Goal:** implement high-value Project panel effects: reveal, replace/folder pick,
  delete confirmation with undo toast, add asset, nest composition, new composition
  from asset and composition-settings hooks.
- **Start:** `apps/native/crates/app/src/linux/panels.rs`,
  `apps/native/crates/app/src/linux.rs`, `apps/native/crates/app/src/linux/project.rs`
  and shared `pm_builtins::media_import` code.
- **Done:** synthetic publications drive the effects in tests, kernel transactions
  and platform replies are asserted, unsupported actions fail truthfully, and no
  pointer injection is needed.

### S2 — composition and editing sheets

- **Goal:** port composition settings/new composition, precompose/release,
  speed/duration, keyframe value/velocity/scale, interpret-footage and expression
  sheets through one GPUI `SheetHost`.
- **Start:** `apps/native/crates/app/src/surface_routes.rs`,
  `apps/native/crates/app/src/surfaces/dialogs.rs`,
  `apps/native/crates/app/src/speed_sheet.rs`,
  `apps/native/crates/app/src/keyframe_sheets.rs`,
  `apps/native/crates/app/src/expression_sheet.rs`,
  `apps/native/crates/app/src/interpret_sheet.rs` and Linux command routing.
- **Done:** headless GPUI tests open, submit and cancel each sheet through command
  dispatch and assert the exact kernel transaction or deliberate no-op.

### S3 — Timeline/Playback/Window command routing

Landed. Linux routes shuttle J/K/L through the shared shuttle state machine,
persists skimming and loop playback, writes and resets the work area, navigates
edges and selected events, and disables tab-model commands with an explicit
unavailable-on-Linux explanation. The Linux audio path carries rate, loop, scrub
and audio-skimming information. Remaining command-surface work belongs to S1/S2/S6
and the convergence layers, not to reopening S3.

### S4 — mount Color and Easing panels

- **Goal:** mount the Color and Easing panels on Linux and implement their platform
  requests/facts, using the landed shared colour popover.
- **Start:** `apps/native/crates/app/src/linux/panels.rs`,
  `apps/native/crates/app/src/linux/panel_view.rs`,
  `apps/native/crates/app/src/colour_model.rs`,
  `apps/native/crates/app/src/colour_picker.rs` and the built-in panel backends.
- **Done:** real panel-runtime tests mount and publish both panels; actions write
  kernel properties with correct undo labels; AppKit colour-panel behavior is not
  copied literally.

### S6 — Settings facts and actions

- **Goal:** publish truthful Linux settings facts and implement host actions for
  shortcut customisation, skimming, general/project rows, version/header rows and
  notification state; hide or refuse rows that Linux cannot truthfully act on.
- **Start:** `apps/native/crates/builtins/src/settings.rs`,
  `apps/native/crates/app/src/linux/panels.rs`, `apps/native/crates/app/src/linux.rs`,
  `apps/native/crates/app/src/linux/workspace.rs` and shortcut/keymap modules.
- **Done:** Settings backend tests inspect rows and platform requests; command tests
  show shortcut writes affecting key resolution; every visible row either works or
  explains why it is unavailable.

## Wave 2 — panels and workflows

### S7 — Captions panel

- **Goal:** add, split and delete captions and import/export SRT and WebVTT through
  the Linux captions surface, including the Import Captions route.
- **Start:** `apps/native/crates/app/src/captions_panel.rs`,
  `apps/native/crates/app/src/linux.rs`, `apps/native/crates/app/src/linux/panels.rs`
  and `engine/crates/pm-captions`.
- **Done:** synthetic projects import exact SRT/WebVTT bytes, edit cues and export
  exact files in tempdirs; command routing tests need no pointer automation.

### S9 — Error Log, diagnostics and notifications

- **Goal:** provide the Linux Error Log window, persistent diagnostic rows,
  unexpected-quit marker and freedesktop notifications for Agent completion and
  questions.
- **Start:** `apps/native/crates/app/src/error_log.rs`,
  `apps/native/crates/app/src/notifications.rs`,
  `apps/native/crates/app/src/linux/entry.rs`,
  `apps/native/crates/app/src/linux/panels.rs` and diagnostics backing in `pm-services`.
- **Done:** service-store tests and headless window tests pass; the notification
  backend is behind a fakeable D-Bus/portal interface.

### S10 — Agent attachments, preview, region pick and consent

- **Goal:** implement file attachments, attachment preview, screen-region selection,
  full-access consent and Agent pause routing on Linux.
- **Start:** `apps/native/crates/app/src/linux/panels.rs`,
  `apps/native/crates/app/src/linux/viewer.rs`,
  `apps/native/crates/app/src/agent_coedit.rs`,
  `apps/native/crates/app/src/agent_clients.rs` and media attachment helpers.
- **Done:** fake portal/file fixtures and command tests cover attachment lifecycle;
  consent is explicit and security-preserving; actual screen-image capture is
  coordinated with the B4 capture lane rather than duplicated.

### S5 — viewer display modes, popout, LUT/CDL and flowchart

- **Goal:** finish channel/display modes after W0-A4F, add the popout viewer,
  LUT/CDL import/export and composition flowchart.
- **Start:** `apps/native/crates/app/src/linux/viewer.rs`,
  `apps/native/crates/app/src/linux/panels.rs`, `apps/native/crates/app/src/viewer2.rs`,
  `apps/native/crates/app/src/colour.rs` and `apps/native/crates/app/src/linux/workspace.rs`.
- **Done:** renderer tests compare fixture pixels or offscreen output where possible;
  popout window state is tested headlessly; unsupported operations remain explicit.
  Parts of this chunk need GPU validation.

### M1 — Home and project library

- **Goal:** implement Linux Home with search, recents, trash, project cards/list,
  posters, rename/reveal and new/open flows.
- **Start:** `apps/native/crates/app/src/project_library.rs`,
  `apps/native/crates/app/src/linux/workspace.rs`,
  `apps/native/crates/app/src/linux/routing.rs`,
  `apps/native/crates/app/src/poster.rs` and library surfaces.
- **Done:** kernel-library fixture tests and headless GPUI surface tests pass; poster
  files are validated on disk when poster rendering is included.

### S11 — remaining panels

- **Goal:** mount the remaining product panels one at a time: Takes, Notes, Perf,
  Mixer, Shader Lab and Panel Library.
- **Start:** the corresponding macOS panel modules in `apps/native/crates/app/src/`,
  `apps/native/crates/app/src/linux/panels.rs`,
  `apps/native/crates/app/src/linux/panel_view.rs` and the portability census row
  for each panel.
- **Done:** each panel compiles through seams or has a documented rewrite, publishes
  truthful facts/actions, and has focused tests. Shader Lab may require GPU
  validation; split panels rather than landing one large incomplete batch.

### S12 — Background Tasks and import routes

- **Goal:** implement the Background Tasks window plus explicit Import Image Sequence
  and Import Folder menu routes; Import Captions remains owned by S7.
- **Start:** `apps/native/crates/app/src/tasks_window.rs`,
  `apps/native/crates/app/src/render_queue.rs`,
  `apps/native/crates/app/src/export_coordinator.rs`,
  `apps/native/crates/app/src/linux/panels.rs` and Linux command routing.
- **Done:** task state survives publication updates truthfully, import routes reuse
  the shared importer, and command-dispatch tests cover enabled/disabled states.

### A5x — input, clipboard and window leftovers

- **Goal:** finish cross-process structured layer/keyframe paste, design bounded or
  off-thread clipboard reads for external payloads, native tab groups and window
  geometry restoration.
- **Start:** `apps/native/crates/app/src/linux.rs`,
  `apps/native/crates/app/src/linux/routing.rs`,
  `apps/native/crates/app/src/linux/project.rs` and shell tab/menu code.
- **Done:** paste works between separate app instances while the structured payload is
  current, unrelated replacement writes invalidate it, UI input does not wait on
  clipboard IO, and tab/geometry behavior has command/headless tests. Schedule this
  in Wave 2 when a slot is free; none of it needs a product decision.

### F1 — Controller startup cutover

- **Goal:** start a Linux project through `session::Controller` on the converged path,
  keeping the existing shell as fallback until parity is proven.
- **Prerequisites:** F0's Linux engine adapter for the Controller `EngineService`
  surface and an extension-capability gate while extension hosting is undecided.
- **Done:** headless/command smoke covers open/edit/save, playback, panel publication,
  close/quit and export routing on the same fixtures; cutover is default only after the parity gate.

## Wave 3 — engine-heavy chunks

Run GPU-heavy validation deliberately; do not weaken tests to make a driver or software rasterizer pass.

### M5 — Scopes

- **Goal:** wire engine scope analysis into the Linux viewer and mount a Scopes dock
  panel with waveform, parade and vectorscope controls.
- **Start:** `apps/native/crates/engine-service/src/scopes.rs`,
  `apps/native/crates/shell/src/scopes.rs`, `apps/native/crates/app/src/colour.rs`,
  `apps/native/crates/app/src/linux/viewer.rs` and `apps/native/crates/app/src/linux/workspace.rs`.
- **Done:** known fixture frames produce reference histogram/waveform values in
  offscreen Vulkan tests, and the panel reads real viewer frames rather than a demo source.

### M3 — proxy and optimized media flow

- **Goal:** implement Settings › Media, rendition generation, Project panel rendition
  actions, Always Play Original, proxy-aware playback and draft export.
- **Start:** `apps/native/crates/app/src/pro_media.rs`, `engine/crates/pm-proxy`,
  `apps/native/crates/app/src/linux/panels.rs`, `apps/native/crates/app/src/linux/engine.rs`,
  `apps/native/crates/app/src/linux/viewer.rs` and export code.
- **Done:** fixture media generation, content-identity invalidation and playback path
  selection are tested; export uses originals unless the person explicitly chooses
  a draft/proxy mode. Depends on S6 settings facts.

### M4 — disk render cache and background rendering

- **Goal:** adopt `pm-engine-service::render_cache` or a deliberately designed Linux
  preview cache, with storage limits, retention, Render Selection, Keep/Delete Rendered
  and background render tasks.
- **Start:** `apps/native/crates/engine-service/src/render_cache.rs`,
  `apps/native/crates/app/src/linux/engine.rs`, `apps/native/crates/app/src/linux/viewer.rs`,
  `apps/native/crates/app/src/pro_media.rs` and storage settings code.
- **Done:** restart hit/miss, invalidation, corruption and disk-pressure tests use a
  temporary XDG cache; no stale frame can be presented as current. Depends on M3
  storage semantics.

### M10 — Studio3D bring-up

- **Goal:** validate Studio3D rendering on Linux, then wire 3D menus, layer creation,
  viewport panes, picking, transform/light tools and export estimate.
- **Start:** `apps/native/crates/engine-service/tests/studio_flat.rs`,
  `apps/native/crates/engine-service/src/studio*`, `apps/native/crates/app/src/gizmo3d.rs`,
  `apps/native/crates/app/src/studio_panes.rs` and `apps/native/crates/app/src/linux/viewer.rs`.
- **Done:** the ignored Linux Studio3D test is unignored or replaced with a truthful
  Linux target, offscreen fixture comparisons pass, and command-dispatch tests cover
  `studio.view` and `new3d` routes.

### M6 — HDR output

- **Goal:** survey GPUI Wayland/X11 and wgpu surface color-management support, then
  implement HDR/PQ/HLG only where supported with correct SDR fallback.
- **Start:** `apps/native/crates/app/src/viewer2.rs`, vendored GPUI Linux backends,
  `gpui_wgpu`, `apps/native/crates/app/src/linux/engine.rs`,
  `apps/native/crates/app/src/linux/viewer.rs` and project color settings.
- **Done:** pixel/colorimetry tests run offscreen where possible, unsupported systems
  prove unchanged SDR output, and the compositor capability matrix is documented.
  Scopes in M5 are useful but are not a substitute for HDR output support.

### S8 — transcription and Generate Captions

- **Goal:** port the transcription model store/runtime integration, Generate Captions
  and speech-related Agent tools to Linux.
- **Start:** `apps/native/crates/app/src/transcription.rs`,
  `apps/native/crates/app/src/captions_generate.rs`,
  `apps/native/crates/app/src/agent_speech.rs`, `apps/native/crates/transcribe` and
  packaging scripts.
- **Done:** a fake runtime contract test plus a tiny audio fixture proves the flow;
  model download/storage locations follow XDG rules; no real speech service or
  credential is required in tests. Depends on S7 for the captions surface.

## Wave 4 — decisions needed before code

These chunks should not start as implementation work until the named product, security or privacy decision is made.

### M7 — extension host

- **Decision needed:** Linux webview technology and the containment/trust model.
- **Goal:** decide and implement the host shape for v1-v4 extensions, including HTTP,
  panels, workspace APIs, menus and containment.
- **Start:** `apps/native/crates/app/src/extensions.rs`, `apps/native/crates/compat-runner`,
  `apps/native/crates/compat-host`, `apps/native/crates/app/src/linux/panels.rs` and
  the native workspace target configuration.
- **Done after decision:** fixture extensions exercise filesystem, network, panel, menu
  and workspace APIs through automated host tests.

### M8 — Store browse/install/publish

- **Decision needed:** after M7; publishing also touches release policy.
- **Goal:** implement Linux Store browsing, verified install/update/uninstall and the
  publishing flow.
- **Start:** `apps/native/crates/app/src/store_window.rs`, `apps/native/crates/app/src/publish.rs`,
  `apps/native/crates/app/src/cloud.rs` and Store/publishing services.
- **Done after decision:** fixture transport and signed fixture releases test install;
  publishing tests use frozen folders and a registry fake, never a real publish.

### M9 — Powermove cloud account and Aero

- **Decision needed:** backend/account availability and the Linux browser-return and
  token-storage design.
- **Goal:** implement Powermove account sign-in/session storage, billing/portal actions
  and the Aero provider/inference path.
- **Start:** `apps/native/crates/app/src/cloud.rs`, `apps/native/crates/app/src/providers.rs`,
  `apps/native/crates/app/src/sign_in.rs`, `apps/native/crates/app/src/linux/agents.rs`
  and Settings account/provider rows.
- **Done after decision:** fake cloud HTTP and Secret Service tests pass; browser opening
  is mocked; no real credentials appear in tests or logs.

### M2 — first-run onboarding and migration

- **Decision needed:** whether Linux onboarding includes account sign-in, and whether a
  Linux v1/Electron profile migration exists in scope.
- **Goal:** implement the first-run state machine, onboarding, applicable migration,
  extension/settings transfer and migration report.
- **Start:** `apps/native/crates/app/src/first_run.rs`, `apps/native/crates/app/src/first_run_stage.rs`,
  `apps/native/crates/first-launch`, `apps/native/crates/migrate` and
  `apps/native/crates/app/src/linux/entry.rs`.
- **Done after decision:** synthetic profile matrix tests mirror the macOS first-run
  coverage and launch headlessly with temporary HOME/XDG directories.

### M11 — updater and What's New

- **Decision needed:** distribution/update policy, including whether updater enablement is appropriate for Linux builds.
- **Goal:** decide how Linux builds are updated, then implement Check for Updates and
  What's New only where appropriate.
- **Start:** `apps/native/crates/app/src/updates.rs`, `apps/native/packaging/linux`,
  Linux command routing and release metadata services.
- **Done after decision:** fixture-feed tests pass and development/shipping gating is
  explicit. Separately, `AGENTS.md` forbids creating release tags, publishing app
  updates or dispatching the release workflow without explicit maintainer authorization.

### T1 — telemetry, hang watchdog and crash reporting

- **Decision needed:** privacy consent and data-retention policy.
- **Goal:** decide what, if anything, Linux may collect; then implement telemetry, hang
  watchdog or crash reporting behind that consent.
- **Start:** `apps/native/crates/app/src/telemetry.rs`, `apps/native/crates/app/src/error_log.rs`,
  Linux entry/exit code and Settings privacy rows.
- **Done after decision:** default-off or consent-gated behavior is proven, payloads are
  documented, and tests assert that no diagnostic or identifier is sent before consent.

### M12 — accessibility

- **Decision needed:** scope of AT-SPI support and whether GPUI upstream work is required.
- **Goal:** establish a Linux accessibility baseline for the dock, panels, canvas controls,
  dialogs and menus: tree, labels, focus, roles and states.
- **Start:** `apps/native/crates/shell/src/linux/host.rs`, `apps/native/crates/app/src/linux/view.rs`,
  `apps/native/crates/app/src/linux/panel_view.rs`, canvas/gizmo widgets and the GPUI
  Linux accessibility layer.
- **Done after decision:** accessibility-tree snapshots or AT-SPI introspection tests cover
  the baseline; no keyboard/pointer injection is used.

## Contributor lanes

These lanes are outside the main convergence sequence. They can proceed independently, but the main sequence should consume rather than duplicate them.

| Lane | Current state and next useful work |
| --- | --- |
| Flatpak and CI | `apps/native/packaging/linux/flatpak/` and `.github/workflows/native-linux.yml` are in `main`. Remaining work is distro validation, sandbox/portal gap resolution, CI expansion and keeping budgets honest; no release publishing is authorized. |
| Manual pointer QA | Use `docs/native/linux-test-matrix.md`. Pointer-driven file-manager drops, docking/layout, mouse selection, real IME use and small-layout checks still need truthful results. |
| B4 capture wiring | The capture crate probes ScreenCast/PipeWire capabilities and exposes `portal::negotiate`, but no app code calls it. Next work is recorder UI/app integration with that API, live PipeWire stream consumption and buffer import, timestamps/color metadata and unsupported-state handling. |
| C8 NVIDIA source storage | PR-tested red fixes landed, including correcting test inputs and precision bounds, but NVIDIA exact source-storage behavior still needs root-cause analysis. Do not loosen exactness tests to hide driver or shader errors. |
| C9 NVDEC random access | `pm-media` now has per-call hardware instrumentation and `examples/seek_stall.rs`; use it to compare `off`, `vaapi` and `nvdec`, then root-cause flush/reset/session lifetime/synchronization stalls. |
| Pre-existing test reds | Kernel and heavy-test fixes continue to land, but known kernel reds remain in CI's `--no-fail-fast` inventory. Fix causes rather than deleting or broadly ignoring tests. |

## C1 measured outcome: audio startup deadline

Linux still permits one extra buffer period in the cold 16-voice integration test,
while strict one-buffer tests (10.667 ms at 48 kHz with a 512-frame buffer) remain
ignored as real-time deadline checks. Two implementation attempts were measured and
not merged: realtime-priority promotion was removed, and per-rate stretch pre-warm
gave no reliable deadline improvement.

The measurement used a heterogeneous 8-core/16-thread mobile x86_64 CPU, with
baseline and pre-warm builds alternating process-for-process, 20 process runs of
four trials each:

- Identical-voice/shared-head strict one-buffer test: baseline 19/20 passing runs,
  worst 12.793 ms, median per-run worst 6.873 ms; pre-warm 19/20, worst 11.478 ms,
  median per-run worst 6.966 ms. Median trial latency moved only from 6.577 ms to
  6.519 ms.
- Distinct-voice strict one-buffer test: baseline 0/20 passing runs, worst 29.993 ms,
  median per-run worst 19.145 ms, median trial 17.623 ms; pre-warm 0/20, worst
  29.458 ms, median per-run worst 19.265 ms, median trial 17.336 ms.
- One documented `PM_AUDIO_PLAYBACK_STRESS` contention run of the pre-warm build:
  shared-head worst 10.918 ms, distinct-voice worst 22.882 ms.

The conclusion is that coefficient pre-warming is correct but not a deadline fix:
shared-head startup is still unreliable and every distinct-voice run misses one
buffer, with the small median improvement inside run-to-run noise. The Linux-specific
21.333 ms integration deadline therefore stays. Removing it needs a real reduction
or pre-deadline elimination of deterministic pre-roll work, or a demonstrated
scheduling breakthrough, not realtime priority or coefficient pre-warming alone.

Any renewed realtime-scheduling design needs a separate bounded render thread as the
only realtime thread, a finite `RLIMIT_RTTIME` budget that cannot cover evaluator
calls, rebuilds or probes, `SCHED_RESET_ON_FORK`, RealtimeKit access through a
maintained D-Bus crate with monotonic operation deadlines rather than a hand-written
blocking wire client, no realtime priority on preparation workers, and visible
handling of watchdog or service demotion. Lowering an app-wide RTTIME budget is
irreversible and is not an acceptable setup step.

## How to contribute

- Read [AGENTS.md](../AGENTS.md) first. The repository is public: run
  `gitleaks git --pre-commit --staged --redact --ignore-gitleaks-allow` before each
  commit and enable the hook with `git config core.hooksPath .githooks`.
- Never commit credentials, tokens, private keys, user-data dumps, screenshots or
  local operational notes. Tests use obviously fake keys only.
- Keep macOS compiling. Put Linux code behind `#[cfg(target_os = "linux")]` or
  `not(target_os = "macos")` next to the macOS implementation, and do not rewrite
  macOS-only files you cannot build.
- Use Rust 1.96.1 and `--locked`; keep a separate `CARGO_TARGET_DIR` per checkout
  because full debug builds are large.
- Format only files you change with `rustfmt +1.96.1 --edition 2024 <files>`. Do not
  use formatting-only edits to hide behavior changes, and do not weaken lint or
  secret-scan gates to make a check pass.
- Use a throwaway profile (`--profile <tempdir>`) and temporary HOME/XDG directories
  for manual testing. Never read or write your real keyring or real Powermove profile
  in tests.
- Do not use keyboard/pointer injection on a live desktop. Prefer command dispatch,
  headless GPUI, kernel/publication tests, fake panel/provider runtimes, offscreen
  rendering and explicit manual matrix rows.
- For UI work, follow the concentric-radius rule (`Outer R = Inner R + Padding`
  through `Radii::nested` or the matching design tokens).
- Put screenshots, logs and other evidence outside the repository. Update
  `docs/native/linux.md`, `docs/native/linux-test-matrix.md` and this plan when
  behavior or status changes.
