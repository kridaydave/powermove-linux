# Linux port plan

This repository ports [Powermove](https://github.com/iterative-computer/powermove)
from macOS to Linux. This file records what works, what is left, and how the
remaining work splits into chunks that can be picked up independently. Build
and run steps are in [native/linux.md](native/linux.md).

## Current state

Tested on Ubuntu 26.04 (x86_64), Wayland (niri) and X11 (Xwayland),
NVIDIA RTX 5050 (driver 595) and AMD Radeon 860M (Mesa RADV 26), Rust 1.96.1.

Works:

- **Engine** (`engine/`): Vulkan through wgpu, FFmpeg decode and export,
  fontconfig fonts, CPAL/ALSA/PipeWire audio with monotonic presentation
  timestamps, Linux memory detection and `malloc_trim` pressure relief.
  `PM_GPU_ADAPTER=nvidia|amd|<name substring>` selects the GPU; device loss
  returns an error instead of hanging. Last full locked workspace run on Radeon:
  3,459 passed, 1 failed (timing-flaky 16-voice audio test), 94 ignored.
  The ignored tests compare against Chromium, Metal, or macOS app captures and
  each carries a reason.
- **CLI export**: H.264 + stereo AAC MP4 on both GPUs.
- **Desktop app** (`apps/native/`): GPUI on Wayland and X11. The shared dock
  workspace is the default launch. It shows the shared timeline and canvas
  tools, the viewer on GPUI's own wgpu device (no CPU readback), and the
  authored V8 panels: Viewer, Project, Properties, Effect Controls, Effects,
  Settings, Agent and Export. Menus are drawn in-window with Ctrl shortcuts.
  Open/Save/Export dialogs use the XDG desktop portal. Verified: open and
  create projects, import media, drag from Project to the timeline, scrub,
  on-canvas transform gizmo, effect edits, playback with audio, and export
  through the Export panel.
- **Fallback**: `POWERMOVE_LINUX_SIMPLE_EDITOR=1` opens the earlier simple
  Linux editor. `--workspace-preview` is an alias for the dock workspace.
- **Stability**: multi-minute playback, seek and edit/undo soaks on both GPUs
  ended without crashes or GPU faults.

Not available on Linux (Apple-only, shown as unavailable): Sparkle updates,
haptics, ScreenCaptureKit recording, Seatbelt sandbox, Quick Look, WebKit
compatibility surfaces, and the Aero core benchmark.

## How to contribute

- Read [AGENTS.md](../AGENTS.md) first. The repository is public: run
  `gitleaks git --pre-commit --staged --redact --ignore-gitleaks-allow`
  before each commit and enable the hook with `git config core.hooksPath .githooks`.
- Keep macOS code compiling. Put Linux code behind `#[cfg(target_os = "linux")]`
  (or `not(target_os = "macos")`) next to the macOS implementation, and do not
  rewrite macOS-only files you cannot build.
- Use `--locked` builds and a separate `CARGO_TARGET_DIR` per checkout; a
  full debug build is large (hundreds of GB across engine and native).
- Use a throwaway profile (`--profile /tmp/...`) for manual testing.
- For UI work, follow the concentric-radius rule (`Radii::nested`).
- Put screenshots, logs and other evidence outside the repository.

Each chunk below lists its goal, where to start, and what "done" means.
Chunks in the same phase can run in parallel unless a dependency is noted.

## Phase A: Close out the desktop port

### A1. Test failures in the shell and built-ins

- Goal: get `pm-shell` and `pm-builtins` to zero failures on Linux.
- Current: `pm-shell` passes on Linux. `pm-builtins` is at 350 passed, 0
  failed and 1 ignored (`--lib`). The remaining ignored test needs macOS
  system font families. The last media-import failures were test fixtures
  that assumed the macOS FFmpeg cache; Linux uses the system FFmpeg, and the
  generated DPX fixtures are made explicitly untagged so newer FFmpeg's
  linear-transfer tag does not change the samples being tested. Two Agent
  panel tests failed only in the first heavily saturated inventory and pass
  singly and in the final full crate run; no product change was made.
- Approach: decide per test whether it is a Linux behavior bug (Ctrl vs Cmd
  mapping, missing platform service) or an expectation that only holds on
  macOS. Fix the first kind; gate the second with
  `#[cfg_attr(not(target_os = "macos"), ignore = "reason")]`.
  Never delete tests.
- Done: `cargo test --locked -p pm-shell -p pm-builtins` passes on Linux.

### A2. Timeline and engine-service test targets

- Goal: the timeline and engine-service test suites pass on Linux.
- Current: `pm-panel-timeline` and `pm-panel-viewerchrome` pass on Linux.
  `pm-engine-service` now builds and passes its Linux-enabled integration
  targets as well as `--lib --test av`; macOS-only harnesses compile to empty
  targets or carry specific ignores. The Studio WGSL integration tests are
  slow in debug builds but pass.
- Approach: keep macOS-only integration harnesses precisely gated, and fix
  Linux rendering or paint differences only where the product is wrong.
- Done: `cargo test --locked -p pm-panel-timeline -p pm-panel-viewerchrome -p pm-engine-service`
  builds and passes.

### A3. Acceptance suite coverage

- Goal: run more of the pinned acceptance inventory on Linux.
- Current: the pinned main report is 1,701 passed, 0 failed and 2,644
  blocked. The legacy headless inventory is 1,426 passed, 0 failed and 3,178
  blocked (up from 1,425 / 1 / 3,178 in this lane's baseline); with every
  runtime backing marked available the metadata-only double is 1,469 / 0 /
  3,135. `cargo test --locked -p pm-acceptance` passes. The one baseline
  failure was the pinned Studio3D camera comparison: native deliberately
  defaults an omitted camera x/y to 0, while explicit layer positions such as
  (3, 2, 6) still compare exactly. Only the effect-admission check is
  serialized: `validate_effect` holds an in-process mutex for that check's
  compiler admissions. Full-inventory acceptance runs are not locked as a
  whole. The Linux desktop driver
  (`crates/acceptance/src/desktop.rs`, `crates/app/src/linux/acceptance.rs`)
  runs 58 normal and held-key cases and the group-split end-to-end case
  against the real controller. It checks GPUI command receipts and the
  resulting kernel state. The run command is in
  [native/linux.md](native/linux.md).
- Approach: extend the desktop driver context by context (timeline, viewer,
  text, pen, shape, panels) and add the workflow fixtures each needs. Update
  the reference only where upstream intentionally changed behavior.
- Done: the blocked count drops with every context, the run report is in the
  PR description, and no previously passing case regresses.

### A4. Viewer overlays and on-canvas tools

- Goal: Linux matches macOS for everything drawn over the viewer.
- Current: the transform marks, bounds and anchor draw in a WGSL pass
  (`engine-service/src/linux_viewer/overlay.wgsl`). Path detail and effect
  handles use the shared GPUI canvas. Layer move and mask vertex editing are
  verified.
- Missing: some viewer channel and quality controls, 3D picking and
  presentation, native canvas text editing, and gradient popovers.
- Not yet verified: the pen and shape tools, snapping guides, safe areas,
  rulers, and the text caret and selection.
- Approach: start from `app/src/gizmo*.rs`, `effect_handles.rs`,
  `pen_tool.rs`, `shape_tool.rs`, `text_edit.rs`, `snap.rs` and
  `app/src/linux/viewer.rs`.
- Done: screenshots of each tool on Wayland and X11, and a test for each
  overlay's hit-testing.

### A5. Input polish

- Goal: text and drag input work reliably.
- Items:
  - Done: typing at 8 ms per key in a panel field kept every character.
    Wayland input-method preedit and commit work in panel fields. Dragging a
    Project item onto the timeline works.
  - Linux file drops now carry the Project panel's `public.file-url` payload
    and media batches use the shared importer (multi-file, folders, image
    sequences and SVG placement); pointer-driven file-manager drops still need
    a manual automation pass. Copy/paste of layers works on the timeline, and
    keyframe clipboard plumbing is implemented. Project thumbnails generate and
    draw for imported external media.
  - Check IME with real fcitx5 and ibus, on X11, and in canvas text layers.
  - Check pointer-driven drag-and-drop from the file manager onto Project, the
    timeline and the viewer, including multi-file and SVG drops (`svg_drop.rs`).
  - Check clipboard copy and paste of keyframes between windows.
  - The Linux timeline uses the shared native outline fallback. Compare it with
    the macOS timeline rendering.
- Done: a written manual test matrix with results, and fixes for any failures.
  Matrix: `docs/native/linux-test-matrix.md`.

### A6. Panel layout issues

- The Properties panel now scrolls to its lower rows, and number scrubbing
  with undo works. At 1024×640 the docked panels remain reachable; at 800×600
  the Viewer panel's transport controls crowd or clip, which belongs to the
  viewer-tools lane rather than dock layout.
- Linux now connects the shell to the kernel workspace store for reads and
  writes, matching the macOS persistence path. Docking, undocking, resizing
  and restart restoration still need a pointer-driven manual pass.

### A7. Export flow

- Goal: the full Export panel works, not only immediate render.
- Current: the render queue, PNG sequence destination, overwrite confirmation
  with archiving, and progress/cancel run in the auxiliary window. MP4/H.264,
  QuickTime/ProRes, WebM/VP9, PNG sequences, still PNGs, and portable `.pmv`
  exports have Linux coverage.
- Done: each export format produces output that `ffprobe` or image/project
  decoding validates, and cancel leaves no partial output.

### A8. Multi-window and project routing

- Goal: several projects and auxiliary windows behave like macOS.
- Current: one Linux instance owns a profile. Later launches forward project
  paths and `file://` URIs to it over a per-profile Unix socket, already-open
  projects are focused, and additional projects open one per window. Window
  menus and shortcuts route to their own window, dirty close/quit prompts offer
  Save / Don't Save / Cancel, recent projects persist, and quitting and
  relaunching restores the open project windows. Native project tabs, window
  geometry restoration, onboarding and account services, and the rest of the
  macOS session command surface are still pending.
- Items: onboarding and account services, more of the macOS session command
  surface, project tabs and window geometry restoration.

### A9. Project save safety

- The kernel save path uses Linux `renameat2` atomic exchange and
  no-replacement rename where a per-save probe proves the volume supports
  them, with the existing link/copy fallback otherwise. File identity follows
  open descriptors through `/proc/self/fd`, retained-version and copy markers
  use Linux `user.*` xattrs, folder sync errors use Linux errno values, and
  save-owner liveness uses the machine ID and `/proc` process start times.
- The save/crash recovery matrix in `pm-kernel`'s `slice2` integration tests
  passes on Linux on tmpfs and ext4.

## Phase B: Platform services

### B1. Config, cache and credentials

- Linux per-user locations are resolved by `engine/crates/pm-paths`: config
  under `$XDG_CONFIG_HOME/powermove`, cache under `$XDG_CACHE_HOME/powermove`,
  and data under `$XDG_DATA_HOME/powermove`. This covers the native profile,
  shell session/layout state, cross-profile locks, engine corpus locations,
  generated media/model corpora, and FFmpeg/tool cache lookup. Explicit
  profile and corpus/toolchain overrides still win. The Linux viewer does not
  yet wire the disk render or translated-shader caches; shader/pipeline cache
  placement remains the C3 lane's work.
- Powermove-managed credentials use the freedesktop Secret Service through
  `keyring`'s synchronous D-Bus backend. There is no plain-file fallback; if
  no provider is available or unlocked, the operation fails with a user-facing
  error. Development fake/refused keychain lanes are preserved.
- Agent-panel ChatGPT sign-in opens the provider's validated HTTPS URL with
  `xdg-open`; Codex owns the OAuth redirect/login completion inside its
  runtime, and Claude's runtime owns its own browser sign-in command. Managed
  runtime pins remain macOS-only, so Linux sign-in currently needs a
  `CODEX_BINARY`/`CLAUDE_BINARY` override until runtime packaging is ported.

### B2. Desktop integration

- Added `com.powermove.native` desktop, AppStream and shared-mime-info files
  plus generated hicolor icons under `apps/native/packaging/linux`.
  `desktop-file-validate` and `appstreamcli validate` pass. In an isolated
  `XDG_DATA_HOME`, a `.pmv` sample is detected as
  `application/vnd.powermove.project` and defaults to the desktop entry.
- The Linux launcher accepts a project path or `file://` URI for the desktop
  entry's `%U`. GPUI's Linux platform already uses `xdg-open` and the OpenURI
  portal for links and revealing files.
- Remaining: opening a second `.pmv` starts another Linux process. Routing it
  into an existing instance waits on the multiwindow/session work in A8.

### B3. Updates and packaging

- Added `apps/native/packaging/linux/package.py`. It builds the release editor
  and GLSL compiler and writes a tarball plus an AppImage when appimagetool
  is supplied. The package contains the desktop/MIME/AppStream files, icons,
  the compiler helper and the host `ffmpeg`/`ffprobe` tools. GUI JavaScript
  and built-in WGSL shaders are compile-time embedded.
- The tarball is byte-reproducible when its inputs are unchanged. Its wrapper
  and the AppImage resolve runtime helpers relative to the executable. The
  artifacts do not vendor system shared libraries, so the distribution
  dependencies in `docs/native/linux.md` remain required.
- Validated on a live Wayland session from throwaway profiles: both the
  AppImage and extracted tarball opened their windows, and the AppImage
  opened a `.pmv` through a percent-encoded `file://` URI.
- Flatpak packaging remains open. Linux CI: a GitHub Actions job on Ubuntu
  with lavapipe for software Vulkan, so GPU tests run headless. Don't add any
  release or publish workflow without the maintainer's approval.
- Updates: rely on the package manager, Flatpak or manually replacing the
  tarball/AppImage. Sparkle stays macOS-only and no updater is enabled in the
  Linux packages.

### B4. Screen recording (optional)

- Replace ScreenCaptureKit with the ScreenCast portal plus PipeWire streams.

## Phase C: Engine follow-ups

### C1. Audio startup deadline

- The 16-voice playback test passes reliably only with a Linux-specific
  21.333 ms deadline. The strict 10.667 ms check is opt-in. Profiling pointed
  to time-stretch computation and producer thread scheduling.
- Approach: pre-warm the stretch state, set real-time or elevated priority for
  the audio producer through rtkit when available, and measure with the strict
  check enabled.

### C2. NVIDIA driver crash

- An early renderer test run crashed with SIGSEGV inside the NVIDIA userspace
  driver. It has not reproduced in serial, 4-thread or 16-thread retries.
- On NVIDIA, Vulkan Loader 1.4.341 has a race in
  `vkSetDebugUtilsObjectNameEXT` that can SIGSEGV at startup independent of
  the pipeline cache; Vulkan Loader 1.4.345 or newer is recommended.
- If it comes back, capture a core dump, the `VK_LAYER_KHRONOS_validation`
  output and `dmesg` (NVRM Xid lines). Then file it with a minimal repro.

### C3. Cold-start shader compile time

- Empty-cache first frames were dominated by eager source/id pipeline and
  shader-module compilation in `Pipelines::new` (about 34 s of a 37–41 s cold
  start in the fixed Linux measurement; an earlier serial cold run took 143 s).
  Vulkan pipeline caches now persist under the XDG cache directory keyed by
  adapter and driver identity, translated GLSL uses the same cache root, and
  source/id/compositing pipelines are lazy or warmed in parallel in the
  background. Measured fixed-project first preview frames are about 3.4 s cold
  and 0.9 s warm on NVIDIA, and 2.0 s cold and sub-second warm on AMD.

### C4. HDR and color

- Linux renders SDR previews only. Add HDR through Wayland color-management
  (`wp_color_management_v1`) where the compositor supports it. Add scopes
  (waveform, vectorscope) on the shared GPU path.

### C5. Hardware video decode and encode

- Linux 4:2:0 H.264/HEVC decode is software in `auto`. Explicit
  `PM_HWACCEL=vaapi|nvdec` probes VA-API or CUDA/NVDEC through FFmpeg
  hwaccel, downloads to the existing planar pool-frame format while
  preserving cropping, and falls back to software on open or decode failure.
  Layered HEVC alpha is excluded from hardware decode, including Annex B
  streams whose VPS signals multiple layers. Opaque 8-bit H.264/HEVC export
  probes `*_nvenc` and `*_vaapi` with the exact output settings in `auto` as
  well as the explicit modes; the probe uses tagged raw luma/asymmetric
  chroma, decodes it, verifies sample values and colour tags, and caches the
  result before falling back to libx264/libx265. 10-bit HEVC, alpha and
  top-left chroma siting stay software. `PM_HWACCEL=off|auto|vaapi|nvdec` is
  documented in `docs/native/linux.md`.
- Measurements on the RTX 5050 / Radeon 860M test machine used 3840x2160 30
  fps 10 s clips through the decode service. H.264 software decode was 237.86
  fps at 337% CPU; NVDEC was 30.93 fps at 88% CPU and VA-API 38.08 fps at
  97% CPU. HEVC software decode was 203.52 fps at 358% CPU; NVDEC was 37.37
  fps at 94% CPU and VA-API 38.20 fps at 96% CPU. Hardware decode is an explicit
  CPU-offload path, not a throughput improvement, because frames are
  downloaded and repacked in CPU pool memory. CUDA/NVDEC and VA-API frame
  hashes matched software exactly for 30 sampled frames of both codecs.
- The same 10 s 4K headless H.264 export changed from 93.17 s on NVIDIA and
  172.86 s on AMD with software encode to 54.03 s with NVENC and 53.35 s
  with VA-API. Outputs kept frame dimensions, frame count, 30 fps timing,
  yuv420p format, BT.709 CICP tags and left chroma siting;
  `PM_HWACCEL=off` produced the x264 encoder. On this machine
  `hevc_vaapi` failed the decoded tagged-frame probe (its output was noisy),
  so HEVC exports through VA-API correctly remained on libx265; NVENC HEVC
  and VA-API H.264 passed.

### C6. Formatting and lint debt

- About 100 engine files fail `cargo fmt --check` (the same files fail
  upstream), and the native build has unused-import warnings in the media and
  app crates. Clean these up in standalone PRs with no behavior change.

## Phase D: Cleanup

- When the dock workspace covers its features, remove the simple editor and its
  adapters (`app/src/linux/{engine,project}.rs` and the
  `POWERMOVE_LINUX_SIMPLE_EDITOR` path).
- Keep up with upstream: merge new `iterative-computer/powermove` commits
  regularly and resolve cfg boundaries in the platform layers.
- Track parity in a table in `docs/native/linux.md`, feature by feature against
  macOS.
