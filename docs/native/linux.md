# Build and run Powermove on Linux

The Linux editor builds from `apps/native` for x86_64. It uses GPUI's Wayland
and X11 backends with wgpu. The simple Linux editor is the current default
while the shared desktop controller is being ported. The viewer uses
`pm-engine-service` to render SDR preview frames on the window's GPU device.
The viewer queues pipeline warm-up when a composition changes. Opening a
project can take longer with a cold shader cache or large embedded media.

## Dependencies

On Ubuntu 26.04, with Rustup installed:

```sh
sudo apt install build-essential pkg-config clang libclang-dev cmake \
  libavcodec-dev libavformat-dev libavutil-dev libswscale-dev ffmpeg \
  libasound2-dev fontconfig fonts-dejavu-core \
  libwayland-dev libxcb1-dev libxcb-xkb-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libvulkan1 mesa-vulkan-drivers xdg-desktop-portal xdg-desktop-portal-gtk
```

Use the Vulkan driver for your GPU. FFmpeg must include `libx264` for H.264
export. The file chooser needs a running desktop portal and a FileChooser
backend for your session. GPUI also handles clipboard and file drops through
the desktop session. The commands use Rust 1.96.1, the version pinned in
`apps/native/rust-toolchain.toml`.

## Editor

Run these commands from the repository root:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
rustup toolchain install 1.96.1 --profile minimal
export CARGO_TARGET_DIR="$PWD/target/native"
cargo +1.96.1 build --locked --manifest-path apps/native/Cargo.toml -p pm-native-app
cargo +1.96.1 build --locked --manifest-path engine/Cargo.toml -p pm-glsl --bin pm-glsl-compiler

"$CARGO_TARGET_DIR/debug/powermove-native"
"$CARGO_TARGET_DIR/debug/powermove-native" --profile /tmp/powermove-test-profile /path/to/project.pmv
```

By default the editor uses `${XDG_DATA_HOME:-$HOME/.local/share}/powermove/native`.
The in-window menu bar uses the shared desktop menu definitions. For supported
commands, Control is the primary shortcut modifier. Rows whose actions need
the full desktop workspace are disabled.
New creates a composition. Import adds an image, video, or audio layer and
retains its original in the profile. Use the ruler or arrow keys to seek,
Space to play or pause, and the inspector's number and keyframe controls to
edit the selected layer. Save writes a portable `.pmv` project. Export offers
H.264 MP4 for the composition or PNG for the current frame, based on the
destination extension.

### Shared workspace preview

Debug builds can open the shared GPUI dock workspace with the Linux project session:

```sh
"$CARGO_TARGET_DIR/debug/powermove-native" --workspace-preview \
  --profile /tmp/powermove-workspace-preview /path/to/project.pmv
```

Omit the project path to see the Welcome view. The preview mounts the authored
TSX Project, Properties, Effect Controls, Effects, Settings, Agent and Export
panels through V8. It uses the Linux SDR viewer, transport and timeline.
Settings, Agent and the Export sheet open in auxiliary GPUI windows. On a
project, Ctrl+E opens the Export sheet. The destination chooser uses the
desktop portal. The immediate render path uses the sheet's delivery options.
The render queue and PNG sequence destination flow are pending.

The shared key resolver treats Ctrl as the primary modifier. The preview
supports the commands that its Linux project session implements. Its
GPUI fields support single-line text and numeric input, with basic mouse
selection, clipboard and input method integration. Use a separate profile for
the preview while the desktop controller, panel adapters, and startup flow
are under development.

### GPU and playback diagnostics

The window and preview share a device and queue. On a hybrid system, GPUI
tries the compositor's adapter first when it can identify it, then other
surface-compatible hardware. Set `ZED_DEVICE_ID` to prioritize a PCI device
ID for the editor. GPUI can fall back if that adapter cannot present to the
window or meet the device requirements. Use `vulkaninfo --summary` to find
the `deviceID` values. `ZED_DEVICE_ID` applies to the window and viewer. The
headless exporter requests its own high-performance Vulkan adapter.

```sh
ZED_DEVICE_ID=0x1114 PM_LINUX_PREVIEW_TRACE=1 \
  "$CARGO_TARGET_DIR/debug/powermove-native" --profile /tmp/powermove-test-profile /path/to/project.pmv
```

`PM_LINUX_PREVIEW_TRACE` prints the selected adapter, preview render times
in milliseconds, and the video and audio media times when each playback
frame is ready. The viewer currently renders at up to 960 pixels on the
longest edge.

Linux audio uses CPAL's default ALSA output. With the PipeWire ALSA plugin,
`pactl list sink-inputs` shows `alsa_playback.powermove-native` during
playback. The audio device clocks video playback. The editor falls back to a
monotonic clock if the device is unavailable. Seeking pauses audio and draws
the requested video frame. Press Play to resume there.

## Headless checks

```sh
scratch="$(mktemp -d)"
fixture=apps/native/crates/acceptance/data/fixtures/portable-media.pmv
"$CARGO_TARGET_DIR/debug/powermove-native" --export "$fixture" "$scratch/frame.png"
"$CARGO_TARGET_DIR/debug/powermove-native" --export "$fixture" "$scratch/clip.mp4"
ffprobe -v error -count_frames -show_streams "$scratch/clip.mp4"

cargo +1.96.1 test --locked --manifest-path apps/native/Cargo.toml -p pm-native-app --bins --tests
cargo +1.96.1 test --locked --manifest-path apps/native/Cargo.toml -p pm-shell --lib --tests
cargo +1.96.1 test --locked --manifest-path apps/native/Cargo.toml -p pm-engine-service --lib --test av
cargo +1.96.1 test --locked --manifest-path apps/native/Cargo.toml -p pm-acceptance
```

The app test command skips examples that depend on the macOS engine service
or a migrated macOS profile. The macOS app's stdio MCP and bundle profile
tests stay in the test inventory with platform-specific ignore reasons.
For wider workspace coverage, exclude crates that still include macOS
integration harnesses, the AppKit and WebKit spikes, and the early V8 spike
that needs a different archive:

```sh
cargo +1.96.1 test --locked --manifest-path apps/native/Cargo.toml \
  --workspace --lib --bins --tests --no-fail-fast \
  --exclude pm-engine-service --exclude pm-builtins --exclude pm-shell --exclude pm-aero-core \
  --exclude pm-native-s1-spike --exclude pm-native-s2-spike \
  --exclude pm-native-s3-spike --exclude pm-native-s5-spike
```

The built-in panel crate also builds on Linux. Its build script bundles the
actual panel sources with Bun and uses `pm-runtime-v8` and its pinned prebuilt
Linux V8 archive. Install the panel dependencies before building:

```sh
(cd apps/native/js/v4 && bun install --frozen-lockfile)
cargo +1.96.1 build --locked --manifest-path apps/native/Cargo.toml \
  -p pm-shell -p pm-engine-service -p pm-builtins
```

The optional [acceptance runtime](acceptance.md) uses Bun and the same
Linux V8 archive. Install the JavaScript dependencies in
`apps/native/js/compat` and `apps/native/js/remote-dom` with
`bun install --frozen-lockfile`, then run the runtime separately:

```sh
cargo +1.96.1 test --locked --manifest-path apps/native/Cargo.toml -p pm-acceptance-runtime
```

The acceptance inventory distinguishes executable headless checks from
missing workflow integration. The full native keyboard dispatch inventory
still needs the full desktop controller and its workflow fixtures. The shell
suite runs a targeted Linux host keyboard-dispatch test. The pinned
acceptance report also records differences in the shared MCP catalog,
shortcut policy, and Studio camera defaults.

## Platform coverage

The simple Linux editor shows the project, SDR viewer, timeline, and basic
inspector. GPUI provides the Wayland and X11 window backends, XDG portal open
and save dialogs, and a window frame-capture path backed by wgpu. Media
decoding and MP4 export use FFmpeg. Export opens a destination picker.

The shared dock preview uses the same view and layout code as macOS. The
full application startup, session controller, macOS panel presentation,
multiwindow project routing, and Timeline and Viewer Chrome adapters remain
Apple-specific. Linux uses the simple timeline with an SDR texture. Viewer
gizmos, scopes, HDR/EDR, disk render cache, WebKit compatibility, sign-in,
Sparkle updates, ScreenCaptureKit, Quick Look, haptics, and Seatbelt are
pending. The Linux build of Aero core reports that it is unavailable.
