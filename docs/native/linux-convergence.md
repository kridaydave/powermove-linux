# Linux convergence design: seam-first onto the desktop architecture

Status: executable design for the first convergence wave. Scope is the public native app and engine crates; contributor-owned lanes are excluded.

## Decision and invariants

Linux converges on the macOS product architecture: one `session::Controller` per editor window, the shared desktop modules, and the existing `pm_shell::integration::Integration` boundary. Linux does not grow a second copy of every feature in `linux::Editor`. The migration is a strangler: the current Linux shell remains the shipping path until the converged path can open, edit, play, export and close projects without regressions.

The invariants are:

1. Both targets compile after every chunk. Linux remains runnable after every chunk.
2. macOS behavior changes are mechanical moves behind adapters, not rewrites. Where a behavior cannot be proven without a Mac, the code stays bit-for-bit in the macOS implementation and only gains a seam call.
3. No keyboard or pointer injection is used in verification. Tests use reducers, kernel assertions, command dispatch, headless GPUI, offscreen rendering and non-interactive smoke launches.
4. A module is not “ported” merely because it compiles. Its visible actions either work through real Linux implementations or truthfully refuse; no silent no-op and no fake platform capability.
5. Extension/WebKit hosting (M7) is outside this design's committed sequence. It needs the separate webview and containment decision.
6. Contributor-owned areas are not touched: Flatpak packaging, GitHub workflows, `engine/crates/pm-render/src/media.rs` and its source-storage tests, `engine/crates/pm-media/src/ff/decoder.rs`, `pm-kernel` `commands_layers` tests, and the screencast/capture crate.

## Evidence baseline

The split is explicit in the binary crate. On Linux, `main.rs` compiles the narrow `linux` tree and calls `linux::entry::run()` (`apps/native/crates/app/src/main.rs:55-64`). On macOS it includes `desktop_modules.rs` and `main_macos.rs` (`apps/native/crates/app/src/main.rs:49-53`); the module list is at `apps/native/crates/app/src/desktop_modules.rs:1-150` and continues beyond that range.

Both shells already implement the same product boundary. `pm_shell::integration::Integration` begins at `apps/native/crates/shell/src/integration.rs:22`; it supplies command dispatch, panel content, menu state, panel menus, drops and status to the shell. The macOS implementation is `session::Bridge(pub Entity<Controller>)` at `apps/native/crates/app/src/session.rs:646`; the Linux implementation is the `Bridge` over `linux::Editor` at `apps/native/crates/app/src/linux/workspace.rs:199-207`. `pm_shell::Host` is already conditional: Linux re-exports the host in `linux/host.rs` (`apps/native/crates/shell/src/lib.rs:43-50`), while macOS re-exports the AppKit host from `native.rs` (`lib.rs:85-95`). This is the convergence point; it is not necessary to invent a second product-facing panel protocol.

The portability audit found that the coupling is concentrated, not uniformly distributed: direct `host.borrow().window` use appears 118 times in 31 production modules, concentrated in `session.rs`, `lifecycle.rs`, `builtins.rs` and `surface_routes.rs`. The corresponding implementation difference is also concentrated: macOS `Host` owns an `NSWindow` and native chrome (`apps/native/crates/shell/src/native.rs:4895`, installed at `:5064`), while Linux `Host` is a GPUI/wgpu host (`apps/native/crates/shell/src/linux/host.rs:20`) with menus, keys and context menus but without macOS tab/page/sheet behavior.

### macOS cross-check on a Linux machine

A Linux-side cross-check was attempted with the `aarch64-apple-darwin` Rust target installed. This command was run from `apps/native`:

```text
cargo +1.96.1 check --locked --target aarch64-apple-darwin -p pm-native-app -j 4
```

It is **not currently a usable macOS compile check on Linux**. It fails before type-checking the app because the `objc2-exception-helper` build script invokes the host `cc` with `-arch arm64` and `-mmacosx-version-min=11.0`; Linux `cc` rejects both options. A cross toolchain and Apple SDK would be required before this command can provide evidence. Therefore the migration cannot claim macOS verification from target-checking here. macOS risk is controlled by cfg discipline, move-only extraction, keeping objc-facing code in cfg-macos files, Linux compile/tests, and review of the diff. If a working cross toolchain becomes available, add the same command as an additional gate, never as the only gate.

### Hard compile closures the design must absorb

Three dependencies are structural, not incidental imports:

1. `pm-engine-service`'s full service is macOS-only today: `lib.rs` includes `macos.rs` only under cfg-macos (`apps/native/crates/engine-service/src/lib.rs:103-104`). Linux compiles only `linux_audio` and `linux_viewer` (`lib.rs:81-84`). The concrete macOS `ViewerConfig` even carries a `metal::MetalLayer` (`macos.rs:269-280`). A Linux `session::Controller` therefore needs an engine runtime seam before it can compile, not merely a GPUI viewer widget.
2. Extension state is embedded in the controller (`session.rs:192`) but the implementation imports WebKit host types (`extensions.rs:6-10`). Since M7 is excluded, convergence needs an explicit extension capability gate/unavailable implementation. It must omit/refuse extension UI and mark extension-dependent rendering/export truthfully; it must not silently drop extension data or effects.
3. Non-extension code uses `pm_compat_runner` utilities: `platform.rs` uses lane policy and text clipboard (`apps/native/crates/app/src/platform.rs:243`, `:310`) and `media_import.rs` uses download/staging/file holds (`media_import.rs:928-1032`). Yet `pm-compat-runner` is only a macOS dependency of the app (`apps/native/crates/app/Cargo.toml:101`). Those file/network/clipboard utilities must be split into a platform-neutral crate or copied behind a narrow service seam before S1/M1 work, or unrelated chunks will inherit the M7 blocker.

## 1. Target architecture

### Shape

```text
+-------------------------------------------------------------+
| desktop product modules (session, panels, sheets, library)  |
| compile on macOS and Linux                                  |
+----------------------------+--------------------------------+
                             |
              pm_shell::integration::Integration
                             |
+----------------------------v--------------------------------+
| app-owned platform seams                                    |
| ShellWindow ModalHost AlertHost SheetHost PlatformIo         |
| TextInput NativeControl NativeMenu ViewerSurface FileDrop    |
| AccessibilityAnnouncer SecretStore Notifications             |
+-------------+-----------------------------+-----------------+
              |                             |
   macOS adapters                  Linux adapters
   AppKit/Metal/UNUser...          GPUI/wgpu/xdg portals/D-Bus
              |                             |
+-------------v-------------+   +-----------v-----------------+
| pm_shell macOS Host       |   | pm_shell Linux Host          |
| NSWindow + native chrome  |   | GPUI window + shared docks   |
+---------------------------+   +------------------------------+
```

The product modules do not know whether the shell is macOS or Linux. They see a small set of synchronous main-thread objects and asynchronous receivers. Platform code stays at the edge. The existing kernel, engine-service, model and render crates stay below this diagram and are not re-architected.

### What `session::Controller` means on Linux

`Controller` is already the product session owner on macOS: it owns the kernel handle, engine service, host, project session, media state, panels and extension state (`apps/native/crates/app/src/session.rs:190-260`). Its constructor currently takes `KernelHandle`, the concrete macOS `Arc<EngineService>`, profile paths, MCP host, and `Rc<RefCell<pm_shell::Host>>` (`apps/native/crates/app/src/session.rs:1505-1513`). The macOS startup constructs those dependencies and passes them through the shell factory at `apps/native/crates/app/src/main_macos.rs:401-455` and `:476-520`.

Two hard type dependencies mean this is not a constructor-wiring port. First, `EngineService`, `Viewer` and `ViewerConfig` exist only inside the cfg-macos include in `pm-engine-service` (`apps/native/crates/engine-service/src/lib.rs:103-104`; definitions begin at `macos.rs:957` and `:1824`); Linux has the narrower `linux_viewer`/`linux_audio` modules instead (`lib.rs:81-84`). Second, `Controller` stores `extensions::Extensions` (`session.rs:192`), while `extensions.rs` imports `MainThreadMarker` and `MacDomHost` directly (`apps/native/crates/app/src/extensions.rs:6-10`). The target therefore keeps `session::Controller` but changes the types at its edge: the engine becomes an `EngineHost`/`ViewerRuntime` seam, and extension hosting becomes a capability gate with a truthful Linux-unavailable implementation until M7. macOS adapters wrap the existing concrete objects; product behavior is not reimplemented in the seam migration.

Linux already starts important lower halves: its editor owns a `KernelHandle`, preview/export rendering helpers, audio state, panels and MCP attachments (`apps/native/crates/app/src/linux.rs:31-48`, `apps/native/crates/app/src/linux/workspace.rs:11-35`). These become the first Linux `EngineHost` implementation and platform startup glue. The end state is:

- `linux::entry` becomes only startup glue: parse arguments, resolve an isolated/product profile, start kernel/engine/MCP, install Linux platform seam implementations, and call the Linux equivalent of the shell's integrated open path.
- `session::Controller` is compiled on Linux and constructed by the same `integration::Factory` pattern as macOS. The factory receives the conditional `pm_shell::Host` and returns `Bridge(Entity<Controller>)`.
- `pm_shell::integration::Integration` remains the shell/product boundary. It may gain additive optional hooks for overlays/modals, but existing methods keep their meaning.
- `linux::Editor` is deleted once its remaining real behaviors are either shared in `Controller` or moved into Linux seam implementations.

### Fate of the current Linux tree

| Current Linux code | Target disposition |
|---|---|
| `linux/entry.rs` | Becomes thin Linux startup glue. Profile safety, kernel/engine startup, MCP startup and instance handoff are shared with the desktop bootstrap where possible. |
| `linux.rs` (`Editor`) | Retired. Command routing, project open/close/save state, export state and panel mounting are superseded by `session::Controller`. Temporary delegation may exist during the strangler phase, but no new feature is added here. |
| `linux/workspace.rs` | Retired as the product bridge. Its workspace-store mapping (`workspace_store`/`write_workspace`, `apps/native/crates/app/src/linux/workspace.rs:90-192`) is evidence for the converged implementation and moves into shared session/workspace code if still needed. |
| `linux/project.rs` | Mostly reusable Linux seam logic. Profile resolution and library attachment (`:18-50`, `:52-90`) remain platform startup logic; file path canonicalization and identity helpers are portable utilities; the hard-coded default project (`:202-206`) is replaced by the New Project form path. |
| `linux/panels.rs`, `linux/panel_view.rs` | Their `PlatformRequest`/builtins mounting knowledge becomes the Linux implementation of the shared built-in panel host. The separate modal panel-window policy is retired as panels move into the desktop dock model. |
| `linux/panel_input.rs` | Becomes the initial GPUI implementation behind `TextInput`; secure-field wiping behavior is preserved. |
| `linux/key_prompt.rs` | Retired as a standalone window once `SheetHost` and secure `TextInput` exist. Its zeroizing submit flow (`linux/key_prompt.rs:121-153`) is the behavior to preserve in the provider-key sheet. |
| `linux/viewer.rs` and `engine-service/src/linux_viewer.rs` | The wgpu texture presentation path becomes the Linux `ViewerSurface` implementation. `Preview::frame` already returns an `Arc<wgpu::Texture>` (`apps/native/crates/engine-service/src/linux_viewer.rs:143-150`); this is the seam's core. |
| `linux/export.rs` | Export coordination belongs in shared export modules. Only Linux file-picker/reveal calls remain as `PlatformIo` uses; it already uses GPUI prompts at `linux/export.rs:348` and `:367`. |
| `linux/agents.rs`, `linux/agent_clients.rs` | Linux agent runtime/account work is reused. Platform interactions (keys, consent prompts, attachments) move behind `SecretStore`, `AlertHost`, `SheetHost` and notification seams. |

## 2. Seam catalogue

The traits below are contract sketches, not a demand for dynamic plugins. They are compile-time platform adapters with a small object boundary where a product module already needs shared ownership. They live in the app crate unless stated otherwise; reusable control primitives belong in `pm-shell`, and existing service policy stays in `pm-services`.

### 2.1 `WindowRef` and `ShellWindow`

**Problem.** Product code uses `NSWindow` as identity, modality owner, key/active state, geometry source and close target. The direct coupling starts in `session.rs` and `lifecycle.rs`; macOS `Host` exposes the concrete window. Linux cannot represent those operations as `NSWindow`.

**Owner.** `apps/native/crates/app/src/seams/window.rs`; the platform host implementation remains in `pm-shell`.

```rust
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct WindowRef(platform::WindowRefImpl); // opaque outside seams

pub trait ShellWindow {
    fn window_ref(&self) -> WindowRef;
    fn key(&self) -> u64;
    fn is_key(&self) -> bool;
    fn is_visible(&self) -> bool;
    fn scale_factor(&self) -> f32;
    fn frame(&self) -> gpui::Bounds<gpui::Pixels>;
    fn title(&self) -> String;
    fn set_title(&mut self, title: &str, subtitle: Option<&str>);
    fn activate(&mut self, cx: &mut gpui::App);
    fn request_close(&mut self, cx: &mut gpui::App);
    fn top_modal(&self) -> Option<ModalId>;
}
```

macOS adapter: wraps the existing `Host`/`NSWindow` (`apps/native/crates/shell/src/native.rs:4895`). Existing host behavior such as frame, key state, page ids, menu publication, context menus and command sending is at `native.rs:7980`, `:8008`, `:8017`, `:8089`, `:8271` and `:8418`.

Linux adapter: extends the existing GPUI host at `apps/native/crates/shell/src/linux/host.rs:20`. It uses GPUI window handles/ids rather than exposing a platform object; GPUI already provides a window id in the Linux routing code (`apps/native/crates/app/src/linux.rs:628-634`) and the host already tracks frame/active state (`linux/host.rs:115-129`). Missing behavior (window ordering, close veto, modal ownership, tabs/pages) is implemented there, not in product modules. Window geometry uses GPUI screen-coordinate bounds; `pm_shell::layout::Rect` remains dock/workspace geometry and is not reused for screen frames.

Unblocks: `session`, `lifecycle`, `entry`, `builtins`, `surface_routes`, tab/workspace behavior in A5x, error/settings/tasks window ownership in S9/S12.

### 2.2 `ModalHost`

**Problem.** macOS sheets are attached to a specific `NSWindow`; AppKit also has rules for background windows and already-attached sheets. The existing alert background policy is explicit at `apps/native/crates/app/src/alert.rs:192-208`. GPUI Linux has no equivalent sheet owner unless the shell provides one.

```rust
pub struct ModalId(pub u64);
pub enum ModalPlacement { Sheet(WindowRef), Centered(WindowRef) }

pub trait ModalHost {
    fn reserve(&mut self, placement: ModalPlacement) -> ModalId;
    fn present(&mut self, id: ModalId, content: gpui::AnyElement, cx: &mut gpui::App);
    fn update(&mut self, id: ModalId, content: gpui::AnyElement, cx: &mut gpui::App);
    fn dismiss(&mut self, id: ModalId, cx: &mut gpui::App);
    fn active(&self, owner: &WindowRef) -> Option<ModalId>;
}
```

The shell owns placement, dimming, focus capture and close interaction. The app owns content and actions. Additive `Integration` hooks can ask the bridge for modal elements; defaults return none, so macOS is unaffected while Linux gains an embedded sheet layer.

macOS adapter: initially delegates to existing child-sheet/`NSWindow` behavior. Linux adapter: embedded GPUI overlay in the shared editor window, using the existing modal/sheet visual precedent in `linux/key_prompt.rs` and panel hosting in `linux/panels.rs`.

Unblocks: alerts, sheets, file-picker parenting, consent prompts, close guards.

### 2.3 `AlertHost`

**Problem.** `alert.rs` mixes a mostly portable alert model with `NSAlert`. The copy/button model is defined at `apps/native/crates/app/src/alert.rs:11-91`; presentation constructs `NSAlert` at `:141-188`.

Split the file into a portable model and platform presenter:

```rust
pub trait AlertHost {
    fn show<A: Clone + 'static>(
        &mut self,
        owner: &WindowRef,
        alert: Alert<A>,
    ) -> async_channel::Receiver<Option<A>>;

    fn show_when_front<A: Clone + 'static>(
        &mut self,
        owner: &WindowRef,
        alert: Alert<A>,
    ) -> async_channel::Receiver<Option<A>>;

    fn dismiss_notices(&mut self, owner: &WindowRef);
}
```

The semantics are the current ones: closing or aborting answers `None`; Return/Escape/Command-D key equivalents follow `Button::key`; destructive/default styling is preserved; a background question waits until its window can host it or truthfully dismisses in a lane/background run.

macOS implementation: the existing `Alert::sheet`/`sheet_with` path at `alert.rs:92-189`. Linux implementation: GPUI alert rendered through `ModalHost`; no separate top-level windows for ordinary questions.

Unblocks: `agent_coedit`, `agent_clients`, `cloud`, `entry`, `project_library`, `storage`, export/recovery close flows, provider keys and most S2/S9/S10 surfaces.

### 2.4 `SheetHost`

**Problem.** The form models are portable but the presenter is AppKit. `surfaces/dialogs.rs` defines `NativePiece`, `Field` and `Surface` at `apps/native/crates/app/src/surfaces/dialogs.rs:45-154`. The AppKit layout implementation is cfg-macos at `surfaces/sheet_layout.rs:68-124`; `sheets.rs` stores `NSWindow`/AppKit controls in `OpenSheet` at `apps/native/crates/app/src/sheets.rs:81-99`. Yet the caller-facing contract is already small and ID-based: actions plus `text`, `popup`, `select`, `set_text`, `enable`, `describe`, `mark`, `changed_colour` and `close` (`sheets.rs:136-234`).

```rust
pub enum SheetEvent {
    Action(String),
    Changed { id: String, value: String },
    Cancelled,
}

pub trait SheetHost {
    fn open_surface(
        &mut self,
        owner: &WindowRef,
        surface: Surface,
        first: Option<&str>,
    ) -> Result<OpenSheetHandle, SheetError>;

    // Bespoke sheets (New Project's size pair/aspect link) lower to the same
    // portable row model rather than constructing AppKit controls.
    fn open_blueprint(
        &mut self,
        owner: &WindowRef,
        sheet: SheetBlueprint,
        first: Option<&str>,
    ) -> Result<OpenSheetHandle, SheetError>;

    fn text(&self, sheet: SheetId, id: &str) -> String;
    fn popup(&self, sheet: SheetId, id: &str) -> Option<usize>;
    fn select(&mut self, sheet: SheetId, id: &str, index: usize);
    fn set_text(&mut self, sheet: SheetId, id: &str, value: &str);
    fn enable(&mut self, sheet: SheetId, id: &str, enabled: bool);
    fn describe(&mut self, sheet: SheetId, id: &str, text: &str, rgb: u32);
    fn mark(&mut self, sheet: SheetId, id: &str, utf16_offset: Option<usize>, rgb: u32);
    fn changed_colour(&self, sheet: SheetId, id: &str) -> Option<String>;
    fn close(&mut self, sheet: SheetId);
}

pub struct OpenSheetHandle {
    pub id: SheetId,
    pub events: async_channel::Receiver<SheetEvent>,
}

pub struct SheetBlueprint {
    pub title: String,
    pub wide: bool,
    pub rows: Vec<SheetRowSpec>,       // text/number/pair/editor/popup/swatch/button rows
    pub footer: Vec<String>,           // stable button ids in display order
    pub footer_leading: Option<String>,
}
```

macOS implementation: adapter over the current `OpenSheet` (`sheets.rs:94-234`) and `from_surface` (`sheets.rs:258` onward), with bespoke sheets such as `new_project_sheet` (`surfaces/library_appkit.rs:28-115`) refactored to emit `SheetBlueprint` before native construction. Its action stream already distinguishes control ids from `changed:<id>` edit notifications (`sheets.rs:31-39`, `:60-68`, `:73-79`), which maps directly onto `SheetEvent`. Linux implementation: new GPUI renderer for the same blueprint rows, validation descriptions, footer buttons, colour wells and expression editor. It uses `TextInput` and `NativeControl` once those seams exist; unsupported row kinds return `SheetError::Unsupported` rather than rendering a partial sheet, and the first chunk may use a narrow internal field implementation that is then replaced.

Important existing evidence: the New Project form is already a platform-independent typed draft with validation (`surfaces/library_form.rs:43-60`, `:113-136`) and its kernel value construction is pure (`surfaces/library_kernel.rs:428-452`). Only `library_appkit.rs` is macOS-specific (`surfaces/library_appkit.rs:25-35`).

Unblocks: S2 sheets (`speed_sheet`, `keyframe_sheets`, `expression_sheet`, `interpret_sheet`, composition/precompose), New Project/home flows, provider keys, media sequence fps, captions generation, publish/sign-in sheets.

### 2.5 `PlatformIo`

**Problem.** `platform.rs` is a useful contract but is implemented directly in AppKit. It includes asynchronous open/save panels (`apps/native/crates/app/src/platform.rs:168-217`), process activity (`:219-237`), URL opening (`:239-267`), import pickers (`:269-285`), pasteboard media (`:340-455`) and Finder reveal (`:899-909`).

```rust
pub enum PickKind {
    Project { save: bool, suggested_name: String, start: Option<PathBuf> },
    Files { extensions: Vec<String>, multiple: bool, folders: bool },
    Media { extensions: Vec<String> },
    Lut,
    Cdl,
}

pub enum PickError { Unavailable, Failed(String) }

pub enum ClipboardMedia {
    Files(Vec<PathBuf>),
    Image { data: Vec<u8>, png: bool },
    Svg(String),
    Text(String),
}

pub trait PlatformIo {
    fn pick(&mut self, owner: &WindowRef, kind: PickKind)
        -> async_channel::Receiver<Result<Option<Vec<PathBuf>>, PickError>>;
    fn clipboard_text(&self) -> Option<String>;
    fn write_clipboard_text(&self, text: &str);
    fn clipboard_media(&self) -> Option<ClipboardMedia>;
    fn open_url(&self, url: &str) -> bool;
    fn reveal(&self, path: &Path);
    fn open_document(&self, path: &Path) -> bool;
    fn begin_activity(&self, reason: &'static str) -> Box<dyn ProcessActivity>;
}
pub trait ProcessActivity: Send {}
```

macOS implementation: the existing functions in `platform.rs`; initially the adapter is a move-only re-export layer.

Linux implementation: use GPUI's platform methods. GPUI Linux implements portal open-file picking at `apps/native/vendor/gpui-ce/crates/gpui_linux/src/linux/platform.rs:399-457`, save-file picking at `:459-520`, `reveal_path` at `:527-529`, `open_url` at `:390-392`, and explicitly reports that mixed file/folder selection is unsupported by the portal at `:522-525`. The current Linux app already uses those APIs in `linux.rs:1487` and `:1542`, `linux/export.rs:348` and `:367`, and calls `reveal_path` in `linux/panels.rs:1116`. Clipboard text uses GPUI clipboard APIs, as in the Linux bridge's `copyText` route (`linux/workspace.rs:245-249`). Process activity is initially a no-op token on Linux unless a real power/scheduler inhibition mechanism is added; the design must not pretend otherwise.

Unblocks: import/replace/export pickers (S1/S5/S7/S12), LUT/CDL import (S5), cloud/browser URLs (M9), reveal actions, paste import, process activity during open/export.

### 2.6 `TextInput`

**Problem.** `pm_shell::text` is macOS-only. It wraps `gpui_macos::native_text::NativeTextSlot` (`apps/native/crates/shell/src/text.rs:1-8`), is explicitly AppKit-only in `available` (`:48-55`), and panics for a non-AppKit raw window in `TextField::new` (`:56-72`). Product panels use it for form, dense, multiline and composer text.

**Owner.** `pm-shell`, because the replacement is a shell control rather than product logic.

```rust
pub enum TextInputKind {
    Primary, Form, FormNumber, DenseText, DenseNumber, Multiline, Canvas, Composer, Secure,
}
pub enum TextEvent {
    Changed(String), Committed(String), Cancelled,
    Selection { start: usize, end: usize }, // UTF-16, canvas
    Key(&'static str), Blurred, Submitted(String),
}

pub trait TextInput {
    fn value(&self) -> String;
    fn editing_text(&self) -> String;
    fn is_editing(&self) -> bool;
    fn set_value(&mut self, value: &str);
    fn replace_from_host(&mut self, value: &str, revision: u64);
    fn set_placeholder(&mut self, value: &str);
    fn set_enabled(&mut self, enabled: bool);
    fn focus(&mut self, window: &mut gpui::Window, cx: &mut gpui::App);
    fn blur(&mut self, cx: &mut gpui::App);
    fn events(&self) -> async_channel::Receiver<TextEvent>;
    fn wipe(&mut self); // secure fields; zeroize owned copies
}
```

macOS implementation: adapter around the existing `pm_shell::text::TextField`. Linux implementation: extend the existing pure-GPUI field in `linux/panel_input.rs` and the secure zeroizing flow proven by `linux/key_prompt.rs:121-153`. The event shape is the existing portable part of `gpui_macos::native_text::TextEvent` (`apps/native/vendor/gpui-ce/crates/gpui_macos/src/native_text.rs:61-80`), moved out of the macOS crate. The public contract must also cover IME/composition, selection, undo, multiline wrapping, numeric filtering, host-versus-edit revision reconciliation and accessibility labeling well enough for canvas text, captions/notes/agent composer use; unsupported editing behavior must be explicit in tests.

Unblocks: sheets, captions panel (S7), notes/takes panels (S11), settings forms (S6), provider keys, search fields, agent composer/co-edit (S10).

### 2.7 `NativeControl` and `NativeMenu`

**Problem.** `pm_shell::native_control` is AppKit-backed. Its control vocabulary is portable (`Kind` at `apps/native/crates/shell/src/native_control.rs:369-400`, `ControlSpec` at `:962-997`), but construction requires an AppKit raw window and is unreachable otherwise (`:1403-1419`). `v4_native` additionally builds `NSMenu` and extracts `RawWindowHandle::AppKit`.

```rust
// ControlSpecData is the owned form of the existing borrowed ControlSpec.
// Values stay serde_json::Value: the existing v4 contract carries strings,
// numbers, booleans, indices and key events through one model-driven shape.
pub trait PlatformControl {
    fn spec(&self) -> &ControlSpecData;
    fn set_value(&mut self, value: serde_json::Value, options: Vec<serde_json::Value>);
    fn set_enabled(&mut self, enabled: bool);
    fn measure(&self) -> (f32, f32);
    fn events(&self) -> async_channel::Receiver<serde_json::Value>;
}

pub trait NativeMenu {
    fn popup(&mut self, owner: &WindowRef, entries: Vec<pm_shell::MenuEntry>, at: (f32, f32));
    fn context(&mut self, owner: &WindowRef, entries: Vec<pm_shell::MenuEntry>, at: (f32, f32));
}
```

macOS implementation: existing `native_control` and `v4_native` behavior. Linux implementation: GPUI controls using the existing `pm_shell::kit` vocabulary and the Linux host's context-menu support; popups/sliders/switches/segmented controls are drawn in GPUI. Native look is not a goal on Linux; behavioral parity, focus order, labels and keyboard interaction are.

Unblocks: v4 built-ins (S4/S11), colour picker menus, settings rows, viewer chrome, panel library, sheet controls, extension-free command surfaces.

### 2.8 `AccessibilityAnnouncer`

**Problem.** macOS announcements currently go through AppKit accessibility objects; the project library calls `crate::v4_native::announce` when the controller emits `HostEffect::Announce` (`apps/native/crates/app/src/project_library.rs:405-408`). Linux uses AT-SPI, and GPUI's support may be incomplete.

```rust
pub enum AnnouncementPriority { Medium, High }
pub trait AccessibilityAnnouncer {
    fn announce(&mut self, owner: &WindowRef, text: &str, priority: AnnouncementPriority);
    fn supported(&self) -> bool;
}
```

macOS implementation: current `v4_native::announce`. Linux implementation: GPUI accessibility/AT-SPI where available; otherwise `supported()` returns false and callers must not treat announcement delivery as guaranteed. This seam intentionally reports capability rather than faking it.

Unblocks: library deletion/undo feedback, background task completion, agent consent/status feedback, settings actions. Full M12 remains an open upstream/platform work item.

### 2.9 `ViewerSurface` and output overlay

**Problem.** macOS viewer presentation is native-layer based. `viewer2.rs` says pixels/output transforms are drawn in the engine's final display pass and the file is main-thread AppKit glue (`apps/native/crates/app/src/viewer2.rs:1-6`). Its `OutputMode` and mastering contract are portable data (`:20-90`), while popouts embed a Metal layer (`Popout` at `:709`, `embed` at `:804`). `playback.rs` and `playhead.rs` also use CALayer/display-link behavior.

Linux already has the alternative rendering core: `pm_engine_service::linux_viewer::Preview` owns a wgpu renderer (`apps/native/crates/engine-service/src/linux_viewer.rs:23`) and `frame` returns a shared wgpu texture plus error/cost (`:143-150`). Playback quality measurement is platform-independent policy wrapped at `:47-86`. The app already presents that texture through GPUI `window.paint_surface`/`SurfaceSource::Texture` in `apps/native/crates/app/src/linux/viewer.rs:206-253`; this is the precedent for `ViewerSurface`, not a new rendering theory.

`ViewerSurfaceHandle` is the cloneable opaque object passed into an engine viewer request; it replaces the macOS-specific `MetalLayer` in `ViewerConfig`.

```rust
pub struct ViewerFrame {
    pub size: (u32, u32),
    pub texture: ViewerTexture, // opaque platform handle
    pub mastering: pm_engine_service::color::Mastering,
    pub cost_ms: f64,
}

pub trait ViewerSurface {
    fn bind(&mut self, owner: &WindowRef, cx: &mut gpui::App);
    fn present(&mut self, frame: ViewerFrame, cx: &mut gpui::App);
    fn set_overlay(&mut self, lines: Vec<OverlayLine>, geometry: OverlayGeometry);
    fn set_output_mode(&mut self, mode: OutputMode) -> Result<(), OutputUnsupported>;
    fn set_visible(&mut self, visible: bool);
    fn snapshot(&mut self) -> gpui::Task<anyhow::Result<image::RgbaImage>>;
}
```

macOS implementation: current Metal layer/output path. Linux implementation: texture-in-GPUI using the existing wgpu texture path and overlay compositor. HDR modes may initially return `OutputUnsupported` on Linux; SDR must be exact. Popout viewers are separate because they need another surface/window, not because the render contract differs.

Unblocks: viewer correctness (W0-A4F reconciliation), LUT/CDL/output work (S5), scopes frame taps (M5), popout viewer, playback/posters, HDR investigation (M6).

### 2.10 `EngineHost` and `ViewerRuntime`

**Problem.** `ViewerSurface` is only the presentation half. `session::Controller` also depends on the concrete macOS engine service and viewer object. That API includes platform types (`ViewerConfig.layer` is a `metal::MetalLayer` at `apps/native/crates/engine-service/src/macos.rs:269-280`) and dozens of playback/editing operations (`Viewer` methods begin at `macos.rs:957`). Linux currently renders frames imperatively through `linux_viewer::Preview` (`linux_viewer.rs:110-150`) while playback state lives in the app's Linux viewer/editor. A direct type substitution is impossible.

**Owner.** `apps/native/crates/engine-service/src/runtime.rs` for the contract and platform-neutral request/status types; macOS and Linux implementations live beside their existing service code.

```rust
pub struct ViewerRequest {
    pub snapshot: Snapshot,
    pub composition: String,
    pub media: MediaCatalog,
    pub output: pm_engine_service::policy::Output,
    pub surface: ViewerSurfaceHandle, // platform opaque; replaces MetalLayer
    pub rate: pm_time::Rate,
    pub end: Option<i64>,
    pub audio: bool,
}

pub trait EngineHost: Send + Sync {
    fn notifications(&self) -> async_channel::Receiver<()>;
    fn open_viewer(&self, request: ViewerRequest) -> anyhow::Result<Box<dyn ViewerRuntime>>;
    fn memory_usage(&self) -> pm_engine_service::memory::CacheUsage;
    fn export_activity(&self) -> ExportActivity; // platform-neutral replacement for jobs::Activity
}

pub trait ViewerRuntime: Send + Sync {
    fn publish(&self, published: &pm_kernel::Published) -> anyhow::Result<()>;
    fn snapshot(&self, snapshot: Snapshot) -> anyhow::Result<()>;
    fn media(&self, media: MediaCatalog) -> anyhow::Result<()>;
    fn command(&self, command: TransportCommand) -> anyhow::Result<()>;
    fn skim(&self, time: Option<Ticks>, input: f64) -> anyhow::Result<()>;
    fn scrub(&self, time: Ticks) -> anyhow::Result<()>;
    fn quality(&self, quality: pm_engine_service::policy::Quality) -> anyhow::Result<()>;
    fn set_shown(&self, shown: bool) -> anyhow::Result<()>;
    fn overlays(&self, stamp: pm_engine_service::policy::Stamp, time: Ticks, geometry: OverlayGeometry) -> anyhow::Result<()>;
    fn status(&self) -> ViewerStatus;
    fn capabilities(&self) -> ViewerCapabilities;
}
```

This is intentionally the initial core, not a transcription of every macOS method. `MediaCatalog`, `ViewerStatus`, `OverlayGeometry`, stamp/output policy types and the trait grow only when a feature chunk compiles a caller that needs another operation; they move into `runtime.rs` platform-neutrally rather than being duplicated. `ViewerCapabilities` records scopes, HDR/output transforms, studio/free-view navigation, display-link pacing, popout/retargeting and settled-frame capture support. Unsupported operations return an error and feature UI uses the capability bits; no Linux method silently succeeds.

macOS implementation: adapter over the existing `EngineService` and `Viewer` (`macos.rs:1824` and `:957`); the adapter is mechanical delegation. Linux implementation: new runtime composition of `linux_viewer::Preview`, `linux_audio`, Linux playback timing currently in `linux/viewer.rs`/`linux.rs`, and later export/render-cache workers. The presentation handle comes from `ViewerSurface`; the runtime must not know whether pixels are presented as a Metal layer or a wgpu texture.

Unblocks: compiling `session::Controller` at all, playback/command routing (S3), viewer/output work (S5), scopes (M5), background render/cache (M4), Studio3D navigation (M10), export/estimate coordination.

### 2.11 `FileDrop` / drop lease

**Problem.** macOS materializes promised drop files and models their lifetime with `gpui_macos::ReceivedDrop`. The type is defined at `apps/native/vendor/gpui-ce/crates/gpui_macos/src/drop_sources.rs:494-539`; publication registers paths at `:580-612`. Product code then uses `ReceivedDrop::for_paths` in session/open and import paths (`apps/native/crates/app/src/session.rs:3043-3048`, `media_import.rs:25-31`). Linux currently receives plain paths and routes them through `Integration::drop_paths` (`apps/native/crates/app/src/linux/workspace.rs:418-420`).

The lower-level import contract is already portable: `pm_builtins::media_import::ReceivedMedia` is implemented by a macOS wrapper at `apps/native/crates/app/src/media_import.rs:12-23`. The missing seam is construction/lifetime.

```rust
pub trait DropLease: Send + Sync + std::fmt::Debug {
    fn owns(&self, path: &Path) -> bool;
    fn keep(&self, paths: &[PathBuf]);
}
pub trait FileDrops {
    fn lease_for_paths(&self, paths: &[PathBuf]) -> Option<Arc<dyn DropLease>>;
    fn clear_incoming(&self, root: &Path) -> std::io::Result<()>;
}
```

macOS implementation: `ReceivedDrop`. Linux implementation: for ordinary file-manager drops the source path is already stable, so no lease is required. For portal/payload drags that materialize bytes, implement a small incoming-directory owner with the same keep/unretained deletion semantics; until such a producer exists, `lease_for_paths` returns `None` and imports treat files as normal disk paths. The seam must not copy every Linux drop unnecessarily.

Unblocks: media import/replace, image sequences, captions import, project-file drops, SVG drops, A5x cross-process clipboard/drop leftovers.

### 2.12 `SecretStore`

**Problem.** Two secret-store contracts already exist and must not be duplicated. Cloud session storage has `Vault` and generic-password `Items` traits at `apps/native/crates/app/src/cloud.rs:32-44`; its macOS implementation uses Keychain items, while `ProfileItems` is a development/profile-session file store (`cloud.rs:155-180`). Separately, provider/account code already uses `pm_agents::edge::Secrets`, a synchronous generic-password trait at `apps/native/crates/agents/src/edge.rs:12-18`.

The Linux implementation already exists for provider secrets: `pm_agents::edge::SecretService` uses the freedesktop Secret Service through the `keyring` crate, deliberately has no plaintext file fallback, and returns user-facing unavailable/locked errors (`apps/native/crates/agents/src/edge.rs:172-225`). The Linux agent environment installs it at `apps/native/crates/app/src/linux/agents.rs:30-34`. The seam work is therefore consolidation, not invention:

```rust
pub trait SecretStore: Send + Sync + std::fmt::Debug {
    fn read(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String>;
    fn write(&self, service: &str, account: &str, bytes: &[u8]) -> Result<(), String>;
    fn delete(&self, service: &str, account: &str) -> Result<(), String>;
}
```

`pm_agents::edge::Secrets` already has exactly this shape. Prefer reusing it, or moving it unchanged to a shared crate if `pm-agents` is too narrow a dependency for cloud storage. Adapt `cloud::Items` to that shared implementation; do not create a third store. `ProfileItems` remains only the explicit development/profile-session mechanism, never a silent product fallback. GPUI's `oo7` credential API (`gpui_linux/src/linux/platform.rs:655-728`) is evidence that Secret Service is available in the platform stack, but Powermove does not need to route through its URL/username-shaped API.

Unblocks: provider keys, cloud account sessions (M9), agent account sign-ins, extension publishing credentials later.

### 2.13 `Notifications`

**Problem.** macOS notifications use `UNUserNotificationCenter` (`apps/native/crates/app/src/notifications.rs:1-28`), but the policy is already separated in `pm-services`: `Capability`, `Authorization`, `AuthorizationHost`, `NotificationHost`, and `Notifications` are at `apps/native/crates/services/src/surface_backing/authorization.rs:7-37` and `:156-235`.

The seam therefore already exists at the policy boundary. Linux needs a host implementation:

- delivery through XDG notifications/D-Bus;
- activation responses routed back to the correct window/thread;
- authorization represented truthfully. XDG notifications generally have no macOS-style pre-authorization prompt, so status is `Authorized` when delivery is available, `Unavailable` when no notification server is present, and `Denied` only if the platform exposes such state.

GPUI Linux already has a notification transport using `notify-rust` at `apps/native/vendor/gpui-ce/crates/gpui_linux/src/linux/system_notifications.rs:1-12`, shows notifications off the UI thread at `:38-87`, and routes activation responses back at `:95-118`. The Powermove adapter should use that platform capability rather than a second D-Bus client unless tag replacement/sound requirements force one.

Unblocks: S9 agent notifications, export/background completion notices, error escalation. Sound parity is not guaranteed; the current bundled macOS sound name is not part of the portable contract.

### 2.14 Settings form chrome

**Problem.** Settings is not just a window seam. The shell's Settings window is explicitly an AppKit sidebar/search/detail construction (`apps/native/crates/shell/src/settings_window.rs:1-11`), and the app form retains an AppKit scroll/widget tree (`apps/native/crates/app/src/settings_window/form.rs:109-120`). The form file is 2,498 lines and the shell window file 1,895 lines, so this is a rewrite of chrome, not a mechanical adapter.

The portable contract should be data/model-first:

```rust
pub struct SettingsPage {
    pub id: String,
    pub title: String,
    pub sections: Vec<SettingsSection>,
    pub rows: Vec<SettingsRow>,
}
pub enum SettingsRow {
    Action { id: String, label: String, enabled: bool },
    Toggle { id: String, label: String, value: bool, enabled: bool },
    Choice { id: String, label: String, values: Vec<String>, selected: usize },
    Text { id: String, label: String, value: String, secure: bool },
    Custom { id: String },
}
pub trait SettingsHost {
    fn open(&mut self, page: Option<&str>);
    fn publish(&mut self, page: SettingsPage);
    fn events(&self) -> async_channel::Receiver<SettingsEvent>;
}
```

macOS can initially keep the existing AppKit host behind this contract. Linux gets a GPUI settings window/panel using `TextInput` and `NativeControl`. The long-term goal is one GPUI form implementation on both platforms only after macOS parity is proven; before that, do not rewrite the macOS settings UI in the same chunk that enables Linux.

Unblocks: S6 settings facts/actions, M3/M4 settings pages, provider/account settings, shortcuts customization.

## 3. Migration sequence

### Execution mechanics

The sequence uses three techniques to avoid a big-bang port:

1. **Move-only macOS extraction.** Portable models are moved out of AppKit files first. The macOS adapter calls the same code; no behavioral edit is hidden inside the move.
2. **Linux compatibility facade.** While the real macOS `session.rs` is still too coupled to compile, Linux may expose a temporary `session::Controller` facade that delegates the subset already implemented by `linux::Editor`. A product module is compiled only when every controller/seam method it calls is real or explicitly refused. The facade is migration scaffolding, not a second long-term architecture, and is removed at the C20 cutover.
3. **Compile plus behavior gate.** Each chunk lists newly compiled modules, but completion requires the named tests. A module that compiles dead-in-the-water is not counted as feature work.

The chunks are ordered. Each is sized as a focused agent-day, but a compile-closure surprise is split at the seam boundary rather than landed half-working. Later chunks correspond to the PLAN ids; feature work becomes compiling and connecting modules through these seams.

### C01 — Modal contracts, GPUI sheet host, and New Project end-to-end

**Goal.** Introduce `AlertHost`, `SheetHost` and the minimal `ModalHost`; implement the Linux GPUI sheet presenter for the rows New Project needs (text/number pair, resolution popup, aspect-link button, colour swatch, validation notes, footer); use it for New Project creation from the existing Linux welcome flow. This is intentionally narrow: it does not implement the full project library browser or every `Surface` row kind.
**Files.** New `app/src/seams/{window,modal,alert,sheet}.rs`; split the portable model out of `alert.rs`; adapt `sheets.rs` behind the trait on macOS; extract a portable New Project `SheetBlueprint` from `surfaces/library_appkit.rs:28-115`; compile `surfaces/sheet_layout.rs` geometry, `surfaces/library_form.rs` and the pure `project_value` part of `surfaces/library_kernel.rs` on Linux; wire `linux/workspace.rs`/`linux/project.rs` so welcome “New Project” opens the sheet instead of always using the hard-coded default at `linux/project.rs:202-206`.
**Seams introduced.** `WindowRef` minimal identity, `ModalHost`, `AlertHost` model/presenter split, `SheetHost`. **Modules newly compiled on Linux.** `surfaces/sheet_layout` geometry, `surfaces/library_form`, the pure part of `surfaces/library_kernel`, portable `alert` model, and the portable New Project blueprint. `surfaces/dialogs` compiles only if its closure is clean; it is not required for the bespoke first sheet. No AppKit presenter modules.
**Tests without input injection.** Existing pure form validation tests (`surfaces/library_tests.rs` has New Project coverage); unit tests for `project_value`; blueprint equality tests proving name/size/link/resolution/fps/duration/background/footer rows survive the AppKit extraction; headless GPUI render of a sheet snapshot; direct dispatch of `SheetEvent::Changed`/`Action` events into the reducer; kernel test that a valid form creates the expected project value; close/cancel returns `None` and writes nothing. **GPU.** No. **macOS risk.** Low but real because `alert.rs`/`sheets.rs` are touched. Keep macOS presenter code move-only; compile Linux and inspect the cfg split. The unavailable macOS cross-check is recorded as a risk, not treated as pass.

### C02 — `PlatformIo` file, URL, reveal and activity adapter

**Goal.** Put pickers, clipboard text/media, URL opening, reveal and process activity behind one contract; move existing Linux picker/reveal users onto it. In the same infrastructure slice, split the non-extension file/network/clipboard utilities used by `platform.rs` and `media_import.rs` out of the macOS-only app dependency edge so later media work does not inherit the M7 blocker.
**Files.** `app/src/platform.rs` split into portable contract plus cfg-macos implementation; new `platform_linux.rs`; call-site updates in `linux.rs`, `linux/export.rs`, `linux/panels.rs` and import/export preparation code; a small platform-neutral utility crate/module extracted move-only from the `pm_compat_runner::{files,net}` uses named in the hard-closure section.
**Seams introduced.** `PlatformIo`, `ProcessActivity`. **Modules newly compiled on Linux.** Portable `platform` contract and the neutral utility module. No desktop feature module is required yet; this is deliberate infrastructure and prevents later sheet/feature chunks from conflicting.
**Tests.** Pure mapping tests for `PickKind` (extensions, multiple, directories); fake portal executor tests that cancellation maps to `Ok(None)` and a missing portal maps to `Err(PickError::Unavailable)`; unit test that mixed file+folder picks are split because GPUI reports `can_select_mixed_files_and_dirs == false`; fake URL log behavior preserved; reveal called only for existing paths; no-op Linux `ProcessActivity` is explicit; file-token hold/release and media-download policy tests run on Linux with loopback fixtures. **GPU.** No. **macOS risk.** Low: adapter/re-export move only. Preserve the lane/development URL-opening guard at `platform.rs:239-267` exactly.

### C03 — Portable `TextInput`

**Goal.** Introduce the shell-level text input contract and Linux GPUI implementation, including secure wiping; convert the C01 sheet host and provider-key prompt path to it.
**Files.** New `pm-shell/src/text_input.rs`; macOS adapter over `pm-shell/src/text.rs`; Linux implementation extracted/generalized from `linux/panel_input.rs`; `linux/key_prompt.rs` behavior folded into a sheet-based provider-key path.
**Seams introduced.** `TextInput`. **Modules newly compiled on Linux.** The text seam itself; no broad panels yet. The key prompt becomes a consumer rather than a standalone implementation.
**Tests.** Unit tests for edit/undo/selection model where model logic exists; headless GPUI focus and text-event tests driven by API calls rather than key injection; zeroization test with an obviously fake key; multiline line-count tests mirroring `text.rs` behavior; secure fields never write clipboard metadata. **GPU.** No. **macOS risk.** Low: existing native text remains the macOS implementation. Do not alter `NativeTextSlot` behavior.

### C04 — `NativeControl`, `NativeMenu`, and announcer primitives

**Goal.** Implement GPUI versions of the control vocabulary needed by sheets and panel chrome; hide menu construction/announcement behind adapters.
**Files.** `pm-shell` control/menu seam modules; Linux host context-menu glue; app `v4_control.rs`/`v4_native.rs` split into portable contract plus cfg-macos implementation.
**Seams introduced.** `NativeControl`, `NativeMenu`, `AccessibilityAnnouncer`. **Modules newly compiled on Linux.** Portable control spec and menu-entry mapping; `colour_model` can compile immediately because it is pure; control-consuming modules wait for later feature chunks.
**Tests.** Control-spec-to-Linux-control snapshot/unit tests; menu-entry reduction tests (separators, disabled, checked); direct dispatch of control events; announcer capability test only checks truthful reporting. No accessibility-tree injection. **GPU.** No. **macOS risk.** Medium-low because v4 glue is central. Keep the existing AppKit control creation path byte-for-byte where possible and add only a trait boundary.

### C05 — `ShellWindow` and Linux host parity for core window behavior

**Goal.** Replace product-facing `NSWindow` identity/geometry/key/close operations with `WindowRef`/`ShellWindow`; extend the Linux host with the missing core window behavior.
**Files.** `seams/window.rs`; `pm-shell/src/linux/host.rs`; `pm-shell/src/native.rs` adapter edge; `session.rs`, `lifecycle.rs`, `entry.rs`, `surface_routes.rs` call-site migration behind the facade/seam.
**Seams introduced.** Full `ShellWindow` and close/modal ownership integration. **Modules newly compiled on Linux.** `host_contract` independent pieces and portable workspace/menu-state logic; prepare but do not yet compile the full session closure.
**Tests.** Reducer tests for close veto/close-intent ordering; menu-state equality tests; command-dispatch tests for closeWindow/closeTab/quit using the existing Linux bridge precedent (`linux/workspace.rs:232-249`); headless window-state fake implementing `ShellWindow`. **GPU.** No. **macOS risk.** Medium because direct `host.window` uses are numerous. Migrate mechanically in small patches inside the chunk and do not change close ordering.

### C06 — Shared bootstrap and Linux controller facade skeleton

**Goal.** Extract shared kernel/engine/MCP startup from `main_macos.rs` where it is already platform-neutral; construct the same dependency set on Linux. Introduce the temporary Linux `session::Controller` facade over the legacy editor so product modules can compile incrementally against one API. Define the extension capability gate here as data plus explicit availability, with the macOS adapter delegating to the existing host and the Linux implementation reporting extensions unavailable; this chunk does not implement any webview or extension runtime.
**Files.** New `app/src/bootstrap.rs`; `main_macos.rs` extraction; `linux/entry.rs`; new `session_linux.rs` facade; minimal `session` module resolution; new extension-capability seam module and cfg platform adapters.
**Seams introduced.** Extension capability gate (not an M7 host); uses all previous ones. **Modules newly compiled on Linux.** Pure `after_open`, `action_toast`, `frame_facts` where dependency closure permits, plus shared bootstrap. Exact module list is validated at implementation time; do not force a module in only to satisfy the plan.
**Tests.** Bootstrap construction with temp profile; kernel attaches library; MCP handoff still works; command-dispatch test through `Integration` reaches the facade; extension-capability tests prove Linux UI/routes are omitted or refuse with a user-visible unavailable error and never alter stored extension entries; legacy Linux smoke remains passing. No input injection. **GPU.** Yes for engine-service startup, but no rendering feature is required; use existing wgpu initialization. **macOS risk.** Medium: startup ordering matters. Extract only code already common and preserve macOS ordering in `main_macos.rs:401-520`. The extension adapter must delegate to the existing host without changing scan, trust or containment behavior.

### C07 — Home/project library surface (M1)

**Goal.** Compile and wire the library surface on Linux through the facade: recents, search, trash/archive where kernel support exists, rename/reveal, New Project through C01, posters where available.
**Files.** `surfaces/library*.rs`, `project_library.rs`, `recent_work.rs`, `action_toast.rs`, `document_paths.rs`, Linux home/welcome integration.
**Seams used.** SheetHost, AlertHost, PlatformIo, TextInput, NativeMenu, AccessibilityAnnouncer. **PLAN mapping.** M1; New Project sheet work also feeds S2.
**Tests.** Existing library reducer/kernel tests on Linux; command-dispatch tests for rename/trash/reveal/new; fake kernel completions by serial; poster loading tested offscreen when available; no click simulation. **GPU.** Posters only; not required for core pass. **macOS risk.** Low-medium. Most modules are product logic; keep macOS presentation adapters unchanged.

### C08 — Composition and editing sheets (S2)

**Goal.** Compile the sheet modules end-to-end on Linux: composition settings/new composition, precompose/release, speed/duration, keyframe value/velocity, interpret footage, expression editor.
**Files.** `speed_sheet.rs`, `keyframe_sheets.rs`, `expression_sheet.rs`, `interpret_sheet.rs`, composition sheet call sites in `session`/`surface_routes`, GPUI sheet host expression/multiline support.
**Seams used.** SheetHost, TextInput, NativeControl, AlertHost.
**Tests.** Existing pure draft/validation tests; kernel command construction assertions; direct `SheetEvent` sequences; parser-error `mark` model test; no keyboard input. Expression evaluation remains queued exactly as macOS. **GPU.** No. **macOS risk.** Low if presenters are already seam-clean; medium for expression editor because marking/multi-line behavior is easy to regress. Preserve the current macOS presenter.

### C09 — Project panel actions and media import parity (S1)

**Goal.** Compile the shared project/media actions on Linux: reveal, replace, delete with undo toast, add/nest/new composition from asset, import sequences/folders, in-app preview substitute for Quick Look.
**Files.** `media_import.rs`, `media_sequence.rs`, `media.rs`, `media_refresh.rs`, `quick_look.rs` substitute path, project panel portions of `builtins`/v4 views, Linux drop planner consolidation.
**Seams used.** PlatformIo, FileDrop, AlertHost, SheetHost, NativeMenu.
**Tests.** Import planner unit tests (numbered sequence, folder, replace); drop lease tests for stable-path and materialized-drop cases; kernel asset/layer assertions; undo-toast reducer tests; no real user profile or keyring. **GPU.** Thumbnails/previews partly; use offscreen render tests where already available. **macOS risk.** Medium because media import is central. Preserve `ReceivedDrop` ownership semantics exactly on macOS.

### C10 — Timeline, playback and window command routing (S3 plus A5x routing leftovers)

**Goal.** Compile the shared command routing and timeline interaction modules on Linux: work-area set/reset, edge/event navigation, shuttle J/K/L, skimming, shared layer-planner commands, tab/window commands where a tab model exists.
**Files.** `frame_facts.rs`, `after_open.rs`, `play_range.rs`, `shuttle.rs`, `skimming.rs`, `timeline_surface.rs` shared portions, command dispatch in `session.rs`; Linux legacy routing is migrated rather than duplicated.
**Seams used.** ShellWindow, NativeMenu; no new heavy seam.
**Tests.** Command-dispatch matrix: command name + args reaches expected kernel call; stale project/document/composition commands cancel; work-area reducer tests; shuttle state-machine tests; no synthetic key events. **GPU.** No. **macOS risk.** Low-medium. This is mostly shared product logic; guard against changing command availability semantics.

### C11 — Colour and Easing panels (S4)

**Goal.** Compile colour picker/easing panel paths on Linux through GPUI controls/menus. Replace the macOS-system-colour-panel dependency with the GPUI colour popover/picker path on Linux; do not port `colour_panel` literally.
**Files.** `colour_model.rs`, `colour_picker.rs`, relevant v4 builtins, `colour.rs` LUT/CDL portions that do not require scopes, Linux colour popover integration.
**Seams used.** NativeControl/Menu, PlatformIo for LUT/CDL, ViewerSurface only for immediate preview refresh.
**Tests.** Colour arithmetic tests; popup/menu model tests; LUT/CDL picker cancellation; command-dispatch to kernel colour/easing properties; optional offscreen colour swatch render. **GPU.** Optional for picker/render validation, not required for panel compile. **macOS risk.** Low; production colour picker is mostly GPUI already, with capture tests platform-gated.

### C12 — Captions panel and import/export (S7)

**Goal.** Compile captions panel on Linux: add/split/delete, SRT/WebVTT import/export, Import Captions sheet/routes.
**Files.** `captions_panel.rs`, captions sheet call sites, shared captions engine crates, FileDrop/PlatformIo integration.
**Seams used.** TextInput, SheetHost, PlatformIo, FileDrop, NativeControl.
**Tests.** Caption model/reducer tests; SRT/WebVTT parse-write fixtures; direct text-model edits rather than typing; file-picker cancellation; kernel assertions for caption operations. **GPU.** No. **macOS risk.** Low-medium: replace only platform text/file interactions, keep caption logic unchanged.

### C13 — Settings facts/actions and first GPUI settings host slice (S6)

**Goal.** Compile the settings model/actions needed for general/project rows, skimming, shortcuts customization and version/header facts. Implement the first Linux GPUI settings host behind `SettingsHost`; do not rewrite every settings page in one chunk.
**Files.** `settings_window.rs` app model split, `settings_window/form.rs` portable row/model extraction, new Linux GPUI settings host, `shortcuts.rs`, `storage.rs` model portions.
**Seams introduced/used.** SettingsHost, TextInput, NativeControl, PlatformIo, SecretStore where provider rows require it.
**Tests.** Settings publication/reducer tests; shortcut action routing; row enable/refusal truthfulness; headless GPUI settings page render; secrets use fake stores/temp profiles only. **GPU.** No. **macOS risk.** Medium. Do not replace the macOS AppKit settings form in this chunk; wrap it.

### C14 — Error Log, notifications and Background Tasks (S9/S12)

**Goal.** Compile error log persistence/window, diagnostics routes, freedesktop agent notifications and background tasks/import sequence menu routes.
**Files.** `error_log.rs`, `tasks_window.rs`, `notifications.rs` split, Linux notification adapter, `surface_routes.rs` routes, export/background-task integration.
**Seams used.** Notifications, ShellWindow, AlertHost, PlatformIo.
**Tests.** Notification policy tests already at the service layer plus adapter fake tests; activation response routes to the correct window/thread by direct callback; persistent diagnostics temp-profile tests; background task projection tests. **GPU.** No. **macOS risk.** Low if UNUserNotificationCenter code remains cfg-macos. Do not weaken authorization semantics.

### C15 — Agent attachments, consent and region pick (S10)

**Goal.** Compile agent attachment/preview/consent/pause flows on Linux, including geometry-only region pick.
**Files.** `agent_coedit.rs`, `agent_clients.rs`, `agent_speech.rs` where applicable, `region_attach.rs`, `pm-shell` region-pick substitute, consent windows in `builtins.rs`.
**Seams used.** AlertHost, SheetHost, TextInput, SecretStore, Notifications, ShellWindow, AccessibilityAnnouncer.
**Tests.** Fake agent runtime/account tests; consent reducer tests; attachment model tests; region geometry unit tests; no screen recording, no real keyring, no input injection. **GPU.** Attachment preview thumbnails partly; offscreen only. **macOS risk.** Medium because agent flows are security-sensitive. No broadened access or changed consent copy/behavior.

### C16 — ViewerSurface in the main editor and output controls (S5 first half)

**Goal.** Implement the first real `EngineHost`/`ViewerRuntime` Linux adapter and compile shared viewer/output controls on Linux using the wgpu texture surface: output mode selection where supported, safe areas/guides overlay, LUT/CDL import/export interactions, composition flowchart shell integration. Playback/transport behavior moves out of the legacy editor only as far as this adapter needs it; unsupported macOS viewer operations stay explicit capability gaps.
**Files.** New `engine-service/src/runtime.rs` contract/types; macOS delegation adapter; new Linux runtime adapter over `linux_viewer`/`linux_audio` and the playback code extracted from `linux/viewer.rs`/`linux.rs`; `viewer2.rs` split into portable model plus platform presenter, `playback.rs`/`playhead.rs` presentation split, overlay compositor integration, `colour.rs` output portions.
**Seams used.** EngineHost/ViewerRuntime, ViewerSurface, PlatformIo, NativeMenu, ShellWindow.
**Tests.** Runtime adapter state-machine tests driven directly; transport command tests; OutputMode parse/mastering tests; overlay-line geometry tests already pure; PlaybackQuality policy tests; offscreen wgpu frame comparison/tolerance tests; direct command dispatch for safe areas/guides/output; capability bits match implemented operations exactly. **GPU.** Yes. Cap parallel work as the plan requires. **macOS risk.** High enough to isolate: do not change Metal layer presentation in this chunk. Linux gets a parallel implementation behind the seam.

### C17 — Popout viewer and viewer visibility lifecycle (rest of S5)

**Goal.** Implement Linux popout viewer windows and visibility lifecycle through `ViewerSurface`; compile popout-related menu/window behavior.
**Files.** `viewer2.rs` popout split, Linux secondary window host, lifecycle/visibility portions of `session.rs`.
**Seams used.** ViewerSurface, ShellWindow.
**Tests.** Offscreen render into main and popout surfaces; visibility state reducer tests; close ordering tests; no pointer/keyboard injection. **GPU.** Yes. **macOS risk.** Medium-high. Keep macOS popout construction at `viewer2.rs:709`/`embed` `:804` unchanged; only abstract the contract.

### C18 — Remaining panels, split per panel (S11)

**Goal.** Compile Takes, Notes, Perf, Mixer, Shader Lab and Panel Library as separate landable subchunks, smallest first. Each subchunk is its own commit but can be one agent slice inside this sequence item.
**Files.** `takes_panel.rs`, `notes_panel.rs`, `perf_panel.rs`, `mixer_panel.rs`, `shader_panel.rs`, `panel_library.rs`, `panel_library_preview.rs`, required `builtins.rs`/v4 glue.
**Seams used.** TextInput, NativeControl/Menu, SheetHost, PlatformIo, ViewerSurface for shader/preview panels.
**Tests.** Panel reducer/publication tests; command dispatch; headless panel render; Shader Lab compile/validation tests without typing; perf panel uses synthetic measurements. **GPU.** Shader Lab and previews yes; others no. **macOS risk.** Medium in `builtins.rs` glue; panel files themselves are mostly product logic.

### C19 — Real-controller compile closure behind a non-shipping gate

**Goal.** Make the real `session::Controller` type-check and link on Linux behind an internal cfg/build gate while the facade remains the shipping path. This is deliberately separate from behavior cutover because the closure includes extension state, pro-media, first-run types, viewer/runtime objects and every remaining `crate::` reference. Extension modules remain gated off; pro-media compiles only far enough to preserve state and report unimplemented generation until M3, unless M3 is pulled earlier.
**Files.** `desktop_modules.rs` cfg split, `session.rs` final import/type cleanup, extension gate stubs, `pro_media` dependency/cfg preparation, first-run type extraction, compile-failure inventory fixed at seam boundaries.
**Seams used.** All core seams; no new user feature.
**Tests.** `cargo check`/targeted tests for the gated build; a module-reference inventory proves no macOS-only type remains in the Linux closure; extension entries in a fixture project survive a load/save round trip even though extension execution is unavailable. The legacy Linux smoke still passes unchanged. **GPU.** No new GPU behavior. **macOS risk.** Medium-high because shared imports/types move. Keep macOS behavior move-only; do not use this chunk to redesign subsystems.

### C20 — Controller cutover and retirement of `linux::Editor` (A5x/core)

**Goal.** Replace the temporary facade with the real converged `session::Controller` on Linux. Linux project windows are constructed through the same factory pattern as macOS. Delete or demote legacy `Editor` code after the converged path passes the parity smoke matrix.
**Files.** `main.rs`/`linux/entry.rs`, `linux.rs` and `linux/workspace.rs` retirement, final `Integration` implementation selection; removal of the C19 internal gate.
**Seams used.** All core seams.
**Tests.** Linux parity matrix: open new/library/file project; edit layer/timeline; import media; captions; export; close-save/don't-save/cancel; quit with blocked close; second instance handoff. All driven by command dispatch/kernel assertions. Existing shell smoke must still print the required readiness line until the shell contract intentionally changes. **GPU.** Yes, because viewer/editor run in the real path. **macOS risk.** Highest structural risk. Mitigate by making this primarily deletion of the facade and cfg flips after all call sites already use shared APIs. Do not combine with a feature chunk.

### C21 — GPU media/caching/scopes sequence (M5, M3, M4, M10, M6)

**Goal.** Re-express the engine-heavy plan as compile-through-seams work after the editor cutover: scopes frame tap/panel (M5), proxy/optimized media (M3), disk render cache/background render (M4), Studio3D (M10), then HDR investigation/implementation (M6).
**Files.** `viewer2`/engine-service output readback, `pro_media.rs`, `render_frames.rs`, `storage.rs`, `pm-scene3d`/studio modules, scopes shell module.
**Tests.** Offscreen frame taps, cache/projection tests, background-render job assertions, storage accounting tests, HDR capability truthfulness tests. No input injection. **GPU.** Yes. Only one GPU-heavy chunk runs with at most one other agent, per the plan. **macOS risk.** Medium-high; isolate engine behavior from presentation changes and keep existing macOS output path stable.

### Items intentionally not committed by this sequence

- **M7 extension host/WebKit** remains blocked on webview technology and containment. Non-extension work must split platform-neutral `pm_compat_runner` utilities from WebKit host dependencies so it does not inherit this blocker.
- **M8 store**, **M9 cloud account**, **M2 onboarding/account**, **M11 updater**, **T1 telemetry/crash reporting**, and **M12 full accessibility** require product/security/privacy decisions or upstream work. SecretStore/Notifications prepared here do not authorize those features.
- **A5x leftovers** (cross-process layer clipboard, off-thread clipboard reads, tab groups/window geometry) are scheduled only after ShellWindow and FileDrop are stable; tab groups need a Linux tab model rather than a pretend adaptation of macOS window tabbing.

## 4. Risks and open questions

1. **Compile closure vs small chunks.** `session.rs` imports much of the desktop surface. The compatibility facade avoids a big-bang compile, but it is scaffolding and can become a shadow architecture if cutover is delayed. Mitigation: no new feature logic in the facade; every method either delegates to existing Linux behavior or calls shared extracted logic; C20 is an explicit deletion/cutover gate.
2. **macOS cannot be compile-checked here today.** The target check fails in `objc2-exception-helper` before app type-checking because Linux `cc` rejects Apple flags. This is the largest verification limitation. Mitigation: move-only extraction, cfg-macos isolation, review, and eventually a working cross toolchain or macOS CI/agent outside this design.
3. **Sheet host fidelity.** AppKit sheets provide focus order, key equivalents, validation-reserved layout, colour wells, popup behavior and multiline editing. A GPUI host can match behavior but is a real implementation, not a skin. Mitigation: C01/C03/C04 are sequenced before the sheet-heavy S2 chunk and tests use direct model events.
4. **Text editing parity.** Native macOS text has system IME/undo/accessibility behavior. GPUI Linux text may not match all of it. The seam must expose capability gaps honestly; composer and captions are the riskiest consumers.
5. **Viewer presentation.** macOS uses Metal layers/display-linked output; Linux uses wgpu textures inside GPUI. Frame pacing, color management, popouts and readback semantics may differ. SDR correctness comes before HDR; unsupported output modes must return explicit errors rather than silently falling back.
6. **GPUI sheet performance.** Large forms (Settings, shortcuts) can create many entities/widgets. The sheet host should reuse control implementations and measure layout/render cost in headless/offscreen tests before the GPUI settings rewrite is expanded.
7. **File drop lifetime.** Linux file-manager drops usually reference stable paths, unlike macOS promised-file drops. Copying every drop would be wasteful; not copying materialized payload drops would lose data. The lease design must distinguish producers.
8. **Notifications differ by platform.** XDG has no exact UNUserNotificationCenter authorization/sound/tag semantics. The service policy can remain shared, but delivery capability is not identical; product copy must not promise macOS-only behavior.
9. **Settings rewrite size.** Settings chrome is thousands of lines and AppKit-load-bearing. Treat it as a staged rewrite behind `SettingsHost`; do not let it block the entire convergence, and do not rewrite macOS settings before Linux parity evidence exists.
10. **Extension/WebKit exclusion.** M7 is out. The extension capability gate is scaffolding for absence, not parity: projects using extension effects/panels cannot be fully rendered or exported on Linux until M7. Detection and user-facing wording for that degradation remain an open product question; stored extension entries must nevertheless survive round trips.
11. **Contributor lanes.** Flatpak/CI, decoder/media internals, kernel command-layer tests and capture/screencast code are excluded. Convergence work must route around them or ask the owning lane rather than editing them.
12. **No-input-injection verification.** Some interactive behaviors (focus restoration, menu key equivalents, drag cancellation) cannot be proven by real input in the automated Linux environment assumed here. The accepted evidence is state-machine/command/API-level tests plus non-interactive smoke; remaining manual QA is outside these chunks and must be explicitly scheduled.
