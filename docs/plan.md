# Linux port plan

This repository ports [Powermove](https://github.com/iterative-computer/powermove)
from macOS to Linux. This file records what works, what is left, and how the
remaining work splits into chunks that can be picked up independently. Build
and run steps are in [native/linux.md](native/linux.md).

## Current state

Validation has used x86_64 Linux in Wayland and X11/Xwayland sessions, including
a hybrid machine with an NVIDIA laptop GPU on the proprietary driver and an AMD
integrated GPU on Mesa RADV. Treat hardware measurements as examples from that
validation hardware, not as guarantees.

| Chunk | Status | Notes |
| --- | --- | --- |
| A1 | landed | `pm-shell` and `pm-builtins` Linux test parity. |
| A2 | landed | Timeline, viewer-chrome and Linux-enabled engine-service targets pass. |
| A3 | landed | `pm-acceptance` passes; keyboard desktop-driver coverage is in place, with a large blocked inventory still available for expansion. |
| A4 | landed | Shape tools, canvas text/IME, rulers/grid/guides/safe areas and fixed preview quality are in main; channel modes, adaptive Auto quality and platform verification follow. |
| A5 | landed | Main has media drops, thumbnails and in-process layer/keyframe clipboard; keyboard layer navigation, Paste state and poster publication fixes are in review. |
| A6 | landed | Properties scrolling, number scrubbing and workspace persistence are in main; pointer-driven layout verification remains manual. |
| A7 | landed | Export panel queue, formats, overwrite archiving and cancellation are in main. |
| A8 | landed | Single-instance routing, multiwindow projects, dirty close/quit and session restore are in main; four correctness follow-ups are in review. |
| A9 | landed | Atomic Linux project saves, recovery and the journal-barrier race fix are in main; retention/ownership hardening is in review. |
| B1 | landed | XDG paths, Secret Service credentials and browser-owned provider sign-in are in main; Settings entry and agent wiring remain open. |
| B2 | landed | Desktop, MIME, AppStream and icon integration are in main. |
| B3 | landed | Tarball/AppImage packaging is in main; Flatpak and Linux CI remain open. |
| B4 | open | Screen recording through the ScreenCast portal is not started. |
| B5 | open | Provider-key entry is unreachable from Linux Settings; sign-in polish remains. |
| B6 | open | Linux stdio MCP launch and agent-client registration are not wired. |
| B7 | landed | Managed Codex/Claude runtime install downloads, verifies and probes pinned Linux x86_64/aarch64 binaries; musl-linux desktop validation remains future work. |
| C1 | open | Linux audio startup does not yet meet the strict one-buffer deadline. |
| C2 | open | The old NVIDIA driver crash is unreproduced; keep diagnostics ready if it returns. |
| C3 | landed | Persistent Vulkan pipeline and translated-shader caches are in main. |
| C4 | open | HDR output and scopes are not wired on Linux. |
| C5 | landed | Software decode by default plus probed NVENC/VA-API encode are in main; probe hardening continues. |
| C6 | open | Formatting and lint debt remain. |
| C7 | open | Linux disk render and proxy caches are not wired. |
| C8 | open | NVIDIA source-storage precision needs investigation. |
| C9 | open | NVDEC random-access stalls need investigation. |
| D | open | Simple-editor cleanup and ongoing upstream parity remain. |

Test facts and limits on main:

- `pm-kernel`'s `slice2` integration tests pass on Linux, including the
  save/crash recovery matrix on tmpfs and ext4. The agents replay suite passes.
- One timing-sensitive journal test was flaky under load. The root cause was a
  journal-barrier registration race shared across platforms; that race fix is
  now in main, with a loaded rerun still part of validating the kernel follow-up.
- `pm-mcp` transport tests still have an occasional port race.
- `cargo test --workspace --no-run` for the native workspace is not clean:
  macOS-only spike targets and a V8 sandbox download still fail. This is
  pre-existing and is why the documented Linux wide-test command excludes those
  targets.
- Mouse-driven flows were not automated on Linux because the test environment
  had no pointer injection: file-manager drag-and-drop, clicking through
  dialogs, cancelling quit by click and mouse text selection still need manual
  or newly automated coverage. Keyboard flows were exercised under Wayland with
  `wtype` and `wl-clipboard`.
- Real fcitx/ibus input-method use was not exercised. Wayland input-method
  preedit/commit paths have targeted coverage only.
- macOS was not compiled in this environment because no Apple SDK was present.
  Linux changes are cfg-gated, but macOS CI must verify them.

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

Status: landed.

Done: `pm-shell` and `pm-builtins` pass on Linux. Linux behavior bugs were
fixed; expectations that only hold on macOS are narrowly gated or ignored with
reasons rather than deleted. Media fixtures no longer assume the macOS FFmpeg
cache.

Regression check:

```sh
cargo test --locked --manifest-path apps/native/Cargo.toml -p pm-shell -p pm-builtins
```

### A2. Timeline and engine-service test targets

Status: landed.

Done: `pm-panel-timeline` and `pm-panel-viewerchrome` pass on Linux.
`pm-engine-service` builds and passes its Linux-enabled integration targets and
`--lib --test av`; macOS-only harnesses are empty or carry specific ignores.

Regression check:

```sh
cargo test --locked --manifest-path apps/native/Cargo.toml \
  -p pm-panel-timeline -p pm-panel-viewerchrome -p pm-engine-service
```

### A3. Acceptance suite coverage

Status: landed for the current pinned coverage; expansion continues here.

Done: `cargo test --locked --manifest-path apps/native/Cargo.toml -p pm-acceptance`
passes. The recorded pinned main report is 1,701 passed, 0 failed and 2,644
blocked. Only the effect-admission check is serialized through its compiler-admission
mutex; full-inventory acceptance runs are not locked as a whole. The Linux desktop
driver in `apps/native/crates/acceptance/src/desktop.rs` and
`apps/native/crates/app/src/linux/acceptance.rs` runs normal and held-key keyboard cases
plus the group-split end-to-end case against the real controller.

Remaining work:

- Extend the desktop driver context by context: timeline, viewer, text, pen,
  shape and panels.
- Add the workflow fixtures each context needs.
- Update references only where upstream intentionally changed behavior.
- Done means the blocked count falls without regressing a previously passing
  case, and the PR includes the run report.

### A4. Viewer overlays and on-canvas tools

Status: landed.

Done: shape variants use the shared shape/pen tool behavior; Linux canvas text
editing uses a hidden GPUI input that owns focus only while editing and follows
the Wayland IME preedit/commit path; finish tickets tie document undo to the
text edit being committed; quit, window close and project replacement finish
canvas text before dirty-state planning or routing; rulers, grid, guides and
safe areas are available; Full/Half/Quarter preview quality choices are wired
through viewer chrome. Colour wells and gradient stops edit through the shared
colour popover.

Follow-ups:

- Viewer channel display modes.
- Measured adaptive Auto quality instead of only fixed quality choices.
- 3D picking/presentation parity.
- X11 verification and verification with real fcitx/ibus input methods.
- Manual pointer-only flows: placing a text layer, a snapping drag, and a
  ruler-guide drag.

Acceptance for the follow-ups: each overlay has a test or an explicit
manual-matrix row, screenshots are stored outside the repository, and no
overlay path bypasses the shared macOS tool implementation without a
documented reason.

### A5. Input polish

Status: landed in main; follow-up fixes are in review.

Done in main: fast typing in panel fields, Wayland input-method preedit/commit
for panel fields, Project-to-timeline drag, Linux file-drop payload shape,
shared importer use for multi-file/folder/image-sequence/SVG drops, generated
Project thumbnails, and copy/paste of layers or keyframes inside the app.
Layer/keyframe payloads are application memory tied to the exact clipboard
write generation; plain text and typed metadata go to the system clipboard.

In review, not in main: shared layer-command routing on Linux (including
`selectNextLayer` and `selectPreviousLayer`), Paste enabled-state based on
clipboard ownership and write generation, and poster publication while a media
readiness probe is pending.

Open:

- Real fcitx/ibus composition, X11 IME, canvas text IME and mouse text
  selection.
- Pointer-driven file-manager drops onto Project, timeline and viewer,
  including multi-file and SVG drops.
- Cross-process structured layer paste. The current structured payload is
  process-local even though the system clipboard carries typed metadata.
- Off-thread clipboard reads. Paste currently reads synchronously in the UI
  path.
- A fresh comparison of the Linux native-outline timeline fallback with macOS
  timeline rendering.

Steps:

1. Finish the in-review command-routing changes in
   `apps/native/crates/app/src/linux.rs` and `layer_commands.rs`.
2. Design a bounded, versioned serialized clipboard representation for layers
   and keyframes, or another cross-process mechanism with explicit ownership
   and invalidation. Test paste between separate app instances and after an
   unrelated clipboard write replaces the payload.
3. Move clipboard reads to a bounded/cancellable worker and publish Paste
   availability without blocking input.
4. Update `docs/native/linux-test-matrix.md` after real pointer and IME passes.

Acceptance: keyboard navigation matches the shared layer-command planner,
Paste is enabled exactly when a usable payload exists, structured paste works
across processes, the UI thread does not wait on clipboard IO, and manual input
matrix rows have results rather than "pending".

### A6. Panel layout issues

Status: landed; manual verification remains.

Done: the Properties panel scrolls to lower rows, number scrubbing with undo
works, panels remain reachable at 1024×640, and Linux reads/writes workspace
arrangements through the kernel workspace store like macOS.

Remaining: run a pointer-driven docking/undocking/resizing/restart restoration
pass. The 800×600 Viewer transport crowding is viewer chrome work in A4, not a
dock-layout regression.

### A7. Export flow

Status: landed.

Done: the Export panel runs the render queue, PNG sequence destination,
overwrite confirmation with archiving, progress/cancel and queued rendering.
MP4/H.264, QuickTime/ProRes, WebM/VP9, PNG sequences, still PNGs and portable
`.pmv` exports have Linux coverage. Cancel leaves no partial output.

Regression evidence for changes: validate output with `ffprobe` or image/project
decoding, including cancellation and overwrite-archive cases.

### A8. Multi-window and project routing

Status: landed in main; correctness follow-ups are in review.

Done in main: one Linux instance owns a profile. Later launches forward project
paths and `file://` URIs over a per-profile Unix socket protected by `flock`;
requests carry deadlines and receive explicit success/error acknowledgements.
Already-open projects focus, additional projects open one per window, menus and
shortcuts route to their own window, dirty close/quit prompts offer Save /
Don't Save / Cancel, recent projects persist, and relaunch restores open project
windows.

In review, not in main: Save As through a symlinked folder, preservation of
trailing-slash path identity, retry/refusal behavior after attachment failure,
and rechecking dirty windows during the quit race.

Still open for parity: native project tab groups, window geometry restoration,
onboarding/account services, and the rest of the macOS session command surface.
One correctness follow-up remains: an activation-only launch can mark failed
editors ready and clear their error while the library is unavailable.

Steps:

1. Finish the follow-up branch in `apps/native/crates/app/src/linux/project.rs`
   and `linux/routing.rs`.
2. Add regression tests for symlink aliases, trailing slashes, failed attach
   retries and dirty-state changes while quit is being coordinated.
3. Only then widen the session surface to tabs, geometry restoration and the
   remaining macOS commands.

Acceptance: two launches cannot write the same project window state, forwarded
opens receive truthful errors, a failed attachment can be retried safely, and
quit cannot close a window that became dirty after its first prompt check.

### A9. Project save safety

Status: landed in main; hardening is in review.

Done in main: the kernel save path uses Linux `renameat2` atomic exchange and
no-replacement rename when a per-save probe proves the volume supports them,
with the existing link/copy fallback otherwise. File identity follows open
descriptors through `/proc/self/fd`, retained-version and copy markers use
Linux `user.*` xattrs, folder sync errors use Linux errno values, and save-owner
identity uses the machine ID and `/proc` process start times. `pm-kernel`'s
`slice2` save/crash recovery matrix passes on Linux on tmpfs and ext4. The
journal-barrier registration race that could drop newly registered clean sync
targets is fixed in main.

In review, not in main: unconfirmed backup moves are excluded from retention,
and hash-proven versions can be offered for explicit recovery when legacy Linux
ownership is uncertain.

Steps:

1. Finish the kernel follow-up in
   `apps/native/crates/kernel/src/project_io/durable.rs` and
   `project_io/transaction.rs`.
2. Run `cargo test --locked --manifest-path apps/native/Cargo.toml -p pm-kernel --test slice2`
   plus the journal and recovery-chain tests.
3. Soak the journal with `pm-journal-soak` on more than one filesystem before
   calling the hardening complete.

Acceptance: retention never treats an unconfirmed moved backup as the backup of
record, uncertain ownership never triggers automatic destructive recovery, and
loaded journal tests remain stable after the race fix.

## Phase B: Platform services

### B1. Config, cache and credentials

Status: landed; agent-facing follow-ups remain in B5-B7.

Done: Linux per-user locations are resolved by `engine/crates/pm-paths` under
the XDG config/cache/data homes. This covers the native profile, shell state,
cross-profile locks, engine corpora, generated media/model corpora and FFmpeg
or tool cache lookup. Explicit profile and corpus/toolchain overrides still win.
Powermove-managed credentials use the freedesktop Secret Service through the
`keyring` crate's synchronous D-Bus backend, with no plain-file fallback. Codex
credential storage and browser-owned ChatGPT/Claude sign-in paths are wired when
a runtime binary is supplied.

Remaining: Settings reachability and sign-in polish (B5), stdio MCP and client
registration (B6), managed Linux runtimes (B7), disk render/proxy caches (C7).

### B2. Desktop integration

Status: landed.

Done: `com.powermove.native` desktop, AppStream and shared-mime-info files and
generated hicolor icons live under `apps/native/packaging/linux`.
`desktop-file-validate` and `appstreamcli validate` pass. `.pmv` files are
detected as `application/vnd.powermove.project`, and the launcher accepts a
project path or `file://` URI. Second opens route through the single-instance
mechanism from A8 rather than starting an independent writer.

### B3. Updates and packaging

Status: landed for tarball/AppImage; distribution work remains open.

Done: `apps/native/packaging/linux/package.py` builds the release editor and
GLSL compiler and writes a tarball that is byte-reproducible when its inputs are unchanged,
plus an AppImage when appimagetool is supplied. The artifacts contain desktop/MIME/AppStream metadata,
icons, compiler helper and host FFmpeg tools. They do not vendor system shared
libraries, so the distribution dependencies in `docs/native/linux.md` remain
required. There is no Linux automatic updater; Sparkle stays macOS-only.

Open steps:

- Add Flatpak packaging, with explicit sandbox/portal decisions for file access,
  Secret Service, GPU devices, FFmpeg helpers and agent runtimes.
- Add a Linux CI job on Ubuntu using lavapipe for software Vulkan so GPU tests
  can run headless.
- Keep release tags, publish workflows and updater enablement blocked on
  explicit maintainer authorization, as `AGENTS.md` requires.

### B4. Screen recording (optional)

Status: open.

Replace ScreenCaptureKit with the XDG ScreenCast portal plus PipeWire streams.

Steps: enumerate portal capabilities, negotiate a restore token and stream
parameters, import PipeWire buffers without unnecessary CPU copies, preserve
time stamps and colour metadata, and expose failure/unavailable states in the
recorder UI. Acceptance is a recorded clip with correct timing, size, colour
and audio behavior on Wayland, plus a clean unsupported result where the portal
or compositor cannot provide it.

### B5. Provider keys and sign-in polish

Status: open.

Current main: `apps/native/crates/app/src/linux/agents.rs` wires the Linux
agent environment and Secret Service backend. `linux/workspace.rs` routes the
`providerKey.openai` and `providerKey.anthropic` commands, and
`linux/key_prompt.rs` has a secure prompt whose main field uses zeroizing
storage and wipes on cancel or successful save. The entry is still unreachable
in practice because the Aero/provider rows are not attached to Linux Settings.
Paste buffers, error handling and lifecycle polish remain incomplete.

Steps:

1. Trace `apps/native/crates/builtins/src/settings.rs` and the Linux panel
   mounting in `apps/native/crates/app/src/linux/panels.rs`; attach the correct
   Aero/provider rows or implement the Linux-specific equivalent so Settings
   can emit the provider-key commands.
2. Zeroize clipboard paste buffers after secure-field use rather than keeping
   ordinary strings alive. Add a password/input-purpose hint to the IME path if
   the Linux GPUI platform exposes one; otherwise document the limitation.
3. Sanitize provider/keychain errors before display or logging. Never include
   a pasted key, account token or backend response body.
4. Define Cancel behavior while a save is in flight: either disable it until
   the write finishes or implement cancellation that cannot leave a partial
   credential write ambiguous.
5. Handle window-spawn failure without leaking state, and complete the error
   row so failures are visible in the correct Settings/prompt surface.
6. Test Secret Service present/locked/absent, browser spawn failure,
   OpenAI/Anthropic key save/remove/sign-out and browser-owned runtime sign-in.

Acceptance: the key entry is reachable from Linux Settings, no secret appears
in logs or reusable memory after paste, every failure has a sanitized visible
error, and cancellation semantics are explicit.

B5 leftovers (shared code, also affects macOS):

- Claude launches still inherit `ANTHROPIC_API_KEY` in their environment; this
  pre-existing shared behavior is unchanged on macOS and Linux.
- X11 secure paste is text-only and avoids `ClipboardItem` copies, but the
  upstream selection/INCR accumulator still uses plain `Vec<u8>` internally;
  returned selection bytes are wiped after zeroizing UTF-8/Latin-1 decoding.
- X11 wire/INCR clipboard buffers are not zeroized.
- The app-owned Wayland clipboard shortcut bypasses the bounded secure read.
- Pending XIM callbacks can still reach a password window.

### B6. Linux MCP stdio and agent-client registration

Status: open.

Current main: `pm-mcp` has a `powermove-mcp` binary and stdio proxy support,
and `pm-mcp/src/registration.rs` already knows several Linux client config
locations. Agent launches nevertheless invoke the current app executable with
`--powermove-mcp`; the Linux `powermove-native` entry point rejects that flag,
and the macOS `agent_clients` desktop module is not compiled on Linux.

Steps:

1. Choose the Linux process shape: either teach `powermove-native` to handle
   `--powermove-mcp` exactly like the macOS entry point, or launch a packaged
   `powermove-mcp` helper. Keep per-run grant-token semantics identical.
2. Compile or port the agent-client registration surface for Linux, using the
   existing review/consent flow in `pm-mcp/src/registration.rs`.
3. Package the chosen helper beside the editor in
   `apps/native/packaging/linux/package.py` if the helper binary is used.
4. Add transport, registration and launch tests with fake provider binaries.
   Reject wrong-profile or wrong-executable ownership rather than attaching to
   an unrelated process.

Acceptance: a fake Codex/Claude run can reach Powermove tools over stdio with
its grant token, token revocation stops access, agent clients can be inspected
and connected/disconnected only after consent, and the packaged app contains
the selected MCP executable path.

B6 leftovers (shared code, also affects macOS):

- `registration.rs` still performs the Claude CLI exchange before checking the exact resulting launch arguments.
- `registration.rs` ownership still depends on configuration shape, and Codex TOML rewrite can normalize blank lines.
- The agent launch grant remains visible in process argv in `launch.rs`/`claude_launch.rs`.
- Loopback server authentication in `transport.rs` remains shared-owner rather than a stronger OS-peer credential check.

### B7. Managed Codex/Claude runtime install on Linux

Status: landed.

Done: `pm-agents/src/runtime.rs` and `fixtures/runtime-pins.json` pin the same
reviewed runtime versions on Linux as on macOS: Codex 0.169.0 and Claude
2.1.280, each for x86_64 and aarch64. The SHA-512 SRIs were computed from the
exact versioned npm tarballs and cross-checked against the registry's versioned
`dist.integrity`; no mutable tags are used. Claude uses upstream's glibc Linux
packages. Upstream publishes musl libc variants for Claude, but those are not
selected because the validated Linux desktop baseline is glibc; musl systems
remain override/future-validation work. Codex publishes one Linux artifact per
architecture, vendored under an `unknown-linux-musl` triple as a static binary,
so that artifact is also the glibc-system artifact.

The installer now selects npm package/version and Codex vendor triple by OS and
architecture, validates registry OS/CPU metadata, extracts the Linux layouts,
sets the executable bit, probes `--version`, and activates the tree with the
same atomic symlink replacement and rollback behavior as macOS. A Linux
`noexec` mount under the managed runtime directory fails before execution with
an error directing the person to an executable profile/XDG data location.
Managed installs live under the profile's `runtimes` directory; the default
Linux profile is already under `pm-paths`' XDG data directory. Runtime
credential homes remain isolated profile data and are not installer inputs.
`CODEX_BINARY` and `CLAUDE_BINARY` overrides retain precedence.

Tests cover pin parsing/selection for every OS/architecture pair, registry
OS/CPU/version/integrity substitution rejection, local-fixture extraction
layouts, executable modes, failed-probe rollback, atomic candidate retention,
and pruning without network access. An ignored network test downloads and runs
the real Linux x64 pins. Both real x64 runtimes were also installed into an
isolated temporary profile and reported `codex-cli 0.169.0` and
`2.1.280 (Claude Code)` from `--version`.

## Phase C: Engine follow-ups

### C1. Audio startup deadline

Status: open.

Current: Linux permits an extra buffer period in the cold 16-voice integration
test, while the strict one-buffer (10.667 ms at 48 kHz with a 512-frame buffer)
tests remain ignored as real-time deadline checks. Profiling points at
time-stretch preparation and producer-thread scheduling.

Steps:

1. Pre-warm or parallelize the stretch state without changing audible output.
2. Use rtkit or another portable real-time priority mechanism when available,
   with a safe fallback and no hard dependency on a particular session service.
3. Measure with the ignored strict tests enabled on an otherwise unloaded
   machine and under the documented contention harness.

Acceptance: the strict cold-start tests pass repeatedly on Linux without a
Linux-specific relaxed deadline, and scheduling failures are reported rather
than hidden.

### C2. NVIDIA driver crash

Status: open, reproduction-dependent.

An early renderer test run crashed inside the NVIDIA userspace driver and has
not reproduced in serial or parallel retries. Separately, Vulkan Loader 1.4.341
has a known `vkSetDebugUtilsObjectNameEXT` startup race on NVIDIA; Vulkan
Loader 1.4.345 or newer is recommended.

If the crash returns, capture a core dump, `VK_LAYER_KHRONOS_validation` output
and kernel NVIDIA error lines, then reduce it to a minimal renderer repro. Do
not add a workaround without evidence that Powermove is violating the Vulkan
contract.

### C3. Cold-start shader compile time

Status: landed.

Done: Vulkan pipeline caches persist under the XDG cache directory keyed by
adapter and driver identity; translated GLSL programs use the shader-cache
root; source/id/compositing pipelines are lazy or warmed in parallel; cache
reads are bounded. The NVIDIA Vulkan Loader startup-race note is documented.
The Linux viewer and export renderer both install the translated-shader cache.

Remaining cache work is not part of this chunk: disk render/proxy caching is
C7.

### C4. HDR and color

Status: open.

Linux renders SDR previews only, and scopes are not wired in the Linux UI.

Steps:

1. Survey the vendored GPUI Wayland/X11 backends and wgpu surface capabilities
   for `wp_color_management_v1` or an equivalent compositor path.
2. Add HDR output only where the compositor and surface support it, with an
   explicit SDR fallback and correct tone mapping.
3. Wire the existing engine scope analysis into the Linux viewer and shared
   Scopes panel; validate waveform/vectorscope values against known frames.

Acceptance: HDR test frames keep their expected colorimetry on supporting
compositors, unsupported systems get correct SDR output, scopes match reference
values, and SDR behavior is unchanged.

### C5. Hardware video decode and encode

Status: landed in main; probe hardening is still open/in progress.

Done in main: opaque 8-bit 4:2:0 H.264/HEVC decode is software in `auto`.
Explicit `PM_HWACCEL=vaapi|nvdec` probes FFmpeg hardware decode, downloads to
the existing planar CPU frame format while preserving cropping and colour
metadata, and falls back to software after failure. Layered HEVC alpha stays on
software decode. Export probes `*_nvenc` and `*_vaapi` with exact output
settings in `auto` as well as explicit modes; the probe encodes tagged raw
luma/asymmetric chroma, decodes it, checks sample values and colour tags, and
caches durable results before falling back to libx264/libx265. Ten-bit HEVC,
alpha and top-left chroma siting stay software. `PM_NVENC_GPU` selects the
NVENC CUDA ordinal independently of the Vulkan adapter.

Open hardening in `engine/crates/pm-export/src/software.rs`:

- A timed-out probe child is killed and waited in the dropping caller's thread.
  Move reaping off the export/probe caller path so a stuck child cannot block
  unrelated work or leak a zombie.
- The probe validates whole-frame means plus a 4×4 regional grid. Extend the
  regional validation to the planned 8×4 grid or document why the coarser grid
  is sufficient.
- Bound concurrent probes per GPU when the driver leaves ffmpeg in D-state.
- Add a per-plane mean-absolute-error check so 8-px bands at 1920 width are
  rejected.
- Pass the caller's absolute deadline through every probe stage.

Acceptance: the hanging-probe test proves callers are not blocked and no child
is left behind, a regional-corruption fixture is rejected, valid NVENC/VA-API
probes still pass, and fallback output preserves the documented software-path contract.

### C6. Formatting and lint debt

Status: open.

The old count of roughly 100 engine files failing `cargo fmt --check` is stale
enough that it should be remeasured rather than repeated as fact. Native media
and app crates also carry warning debt.

Steps:

1. Measure with `cargo fmt --manifest-path engine/Cargo.toml --all -- --check`
   and the corresponding native workspace command.
2. Split purely mechanical formatting into standalone PRs with no behavior
   change.
3. Fix warnings crate by crate and add the smallest useful clippy gates only
   after the baseline is clean.

Acceptance: formatting checks pass in both workspaces and new warnings are not
hidden behind broad allows.

### C7. Disk render and proxy caches on Linux

Status: open.

Current: the Linux viewer renders through `pm-render::Renderer` directly and
installs only the translated-shader/pipeline caches. The engine-service disk
render cache exists, but Linux preview playback does not wire it, and there is
no Linux user flow for generated proxy/optimized media.

Steps:

1. Decide whether Linux should adopt `pm-engine-service::render_cache` or a
   smaller preview cache at the direct-renderer boundary. Do not create a
   second inconsistent cache identity.
2. Place derived data under the XDG cache home through `pm-paths`, with explicit
   size/retention controls and correct invalidation inputs.
3. Wire proxy generation/storage through `pm-proxy`, keeping export on original
   media unless the user explicitly chooses a draft/proxy mode.
4. Add tests for restart hits, invalidation after edits/media changes, disk
   pressure, corrupt entries and no stale-frame display.

Acceptance: playback can reuse valid rendered frames across restarts, proxies
are clearly marked and never silently used for high-quality export, and cache
contents are derived data that can be deleted safely.

### C8. NVIDIA source-storage precision

Status: open.

`engine/crates/pm-render/src/media/source_storage_tests.rs` contains exact
source-storage tests, including negative/superwhite preservation and single
rounding into RGBA8. NVIDIA-specific precision behavior still needs root-cause
work; do not loosen the tests to hide it.

Steps: reproduce the failing assertions with the NVIDIA Vulkan adapter, compare
AMD/lavapipe, inspect the conversion/store shader path in
`engine/crates/pm-render/src/media.rs`, and determine whether the error is in
shader rounding, texture format conversion or readback expectations. Acceptance
is exact passing source-storage tests on NVIDIA and at least one non-NVIDIA
Vulkan implementation.

### C9. NVDEC random-access stall

Status: open.

Sequential CUDA/NVDEC decode is correct but slow because frames are downloaded
and repacked. Random-access/seek behavior still has a stall report that has not
been root-caused.

Steps: build a small repeated random-seek repro over the decode service, compare
`PM_HWACCEL=off`, `vaapi` and `nvdec`, instrument decoder flush/reset and CUDA
session lifetime in `engine/crates/pm-media/src/ff/decoder.rs`, and determine
whether the stall is FFmpeg, driver, decode-session reuse or Powermove-owned
synchronization. Acceptance is bounded random-access decode with correct frames
or a documented external cause plus a safe fallback that avoids the stall.

## Phase D: Cleanup

Status: open.

- When the dock workspace covers the simple editor's remaining uses, remove the
  simple editor and its adapters (`apps/native/crates/app/src/linux/{engine,project}.rs` and the
  `POWERMOVE_LINUX_SIMPLE_EDITOR` path). Do not remove it while it is still the
  only practical fallback for untested input or viewer paths.
- Keep up with upstream: merge new `iterative-computer/powermove` commits
  regularly and resolve cfg boundaries in the platform layers.
- Track parity in `docs/native/linux.md`, feature by feature against macOS, and
  keep this plan synchronized whenever a chunk lands or changes state.
