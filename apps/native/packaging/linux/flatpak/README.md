# Flatpak packaging

`com.powermove.native.yml` is Powermove's Flatpak manifest. It builds the
release editor and GLSL compiler from this tree, builds the FFmpeg the editor
links and spawns, and installs the desktop entry, AppStream metadata, MIME type
and hicolor icons from `apps/native/packaging/linux`.

```sh
flatpak remote-add --user --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak-builder --user --install --force-clean build-dir com.powermove.native.yml
flatpak run com.powermove.native
```

`flatpak-builder` needs the Flathub remote to resolve `org.freedesktop.Sdk`
25.08 and `org.freedesktop.Sdk.Extension.rust-stable`; installing the manifest
is per-user, so nothing here needs root. The bundle it produces is a packaging
input only: this repository publishes no Flatpak bundle, no tag and no update
channel from it.

## What it does not vendor

The runtime provides glibc, Wayland and X11 client libraries, libxkbcommon,
fontconfig, Mesa (Vulkan and GL), libva, ALSA and PipeWire. The manifest ships
no copy of any of them, so the distribution dependencies in
[`docs/native/linux.md`](../../../../docs/native/linux.md#linux-packages) remain
the list of what the tarball and AppImage need. The one library the manifest
builds itself is FFmpeg, because the editor links the AV* libraries it was
compiled against and spawns the matching `ffmpeg`/`ffprobe`.

## Sandbox decisions

### File access: the document portal, not the home directory

The manifest grants no `--filesystem` path. Open, Save, Export and drag-in go
through the `org.freedesktop.portal.FileChooser` portal that GPUI's Linux host
already calls, and the portal hands the sandbox document paths under
`$XDG_RUNTIME_DIR/doc` that stay readable while the document is open.

What breaks: an absolute path outside anything granted — a project opened by
path from a shell, a recently used entry pointing into `$HOME`, media beside a
project whose folder the portal never granted — is unreadable inside the
sandbox. Opening through the app's file chooser works. A distributor who wants
the wider access trades the sandbox for it explicitly, for example
`--filesystem=home`, and says so; the manifest does not.

### Secret Service: provider keys stay outside the sandbox

`--talk-name=org.freedesktop.secrets` is the only talk-name granted. Agent
provider API keys live in the Secret Service collection the app already reads,
so they are not written into the sandbox's private files and are shared with
any other installation of the app on the same account.

What breaks: the host must run a Secret Service implementation (GNOME Keyring,
KWallet, or an unlocked keyring in the session). Without one the store is
unavailable, the app cannot save or read provider keys, and sign-in has to be
redone per run; tests and headless hosts select their own store through the
existing `PM_AGENT_LIVE` and keyring plumbing rather than this manifest.

### GPU: `--device=dri`

`--device=dri` exposes the render and video nodes. wgpu picks a Vulkan adapter
from the runtime's Mesa, and VA-API decode/encode uses the same nodes through
the FFmpeg module's `--enable-vaapi --enable-libdrm`.

What breaks: NVIDIA's proprietary path needs `/dev/nvidia*` nodes, which this
flag does not grant; a machine that only has the proprietary driver gets the
runtime's software Vulkan (lavapipe) instead of hardware. Adding
`--device=all` or a targeted `--filesystem=/dev/nvidiactl` would enable it, and
is left as a distributor decision rather than assumed here. GPU behaviour is the
same surface described in
[`docs/native/linux.md`](../../../../docs/native/linux.md#gpu-and-playback-diagnostics).

### FFmpeg helpers

The FFmpeg module builds release 9.0.2, the release
`engine/third_party/ffmpeg/sources.lock` pins, with the same LGPL posture as
`engine/third_party/ffmpeg/build.sh`: `--disable-gpl --disable-nonfree
--disable-version3`, no libx264 and no libx265. It installs headers and shared
libraries into `/app` (so `PM_FFMPEG_DIR=/app`, set as a finish-arg, is the same
prefix the build linked) and `ffmpeg`/`ffprobe` into `/app/bin`, where the app
resolves helpers beside the editor binary. Licence texts are installed under
`/app/share/licenses/ffmpeg`.

What breaks: software H.264 and HEVC export use libx264/libx265, which this
build deliberately omits — the same limitation the shipped macOS FFmpeg build
documents in `engine/crates/pm-export/src/software.rs`. Hardware encoders from
the same build (`h264_vaapi`, `hevc_vaapi`) work with `--device=dri`; NVIDIA's
`*_nvenc` encoders need CUDA headers, which the SDK does not carry, so they are
not built. A distributor who wants software export builds a GPL variant and
carries the notices and corresponding source for it, exactly as
[`docs/native/linux.md`](../../../../docs/native/linux.md#linux-packages) says
of the tarball's host FFmpeg.

### Agent runtimes

Nothing is bundled for the agent runtimes (`codex`, `claude` and the rest) and
none is reached through the host. Inside the sandbox `PATH` is `/app/bin` plus
the runtime, so a host-installed runtime is invisible.

What breaks: provider panels that need an external runtime report it missing
until a distributor ships one in `/app/bin` or as a separate Flatpak extension.
The manifest does not grant `--filesystem=host` for this, because that would
hand the sandbox the whole home directory for a dependency no app needs at
startup.

### Network and audio

`--share=network` is required for provider sign-in and model calls; remote media
opens over it too. `--socket=pulseaudio` carries playback and recording through
PipeWire's PulseAudio compatibility server. Screenshot and screen-capture
portals are not granted yet: `xdg-desktop-portal`'s ScreenCast hands out a
PipeWire node through `$XDG_RUNTIME_DIR/pipewire-0`, so a build with recording
enabled adds `--filesystem=xdg-run/pipewire-0` and the matching portal
interface at the same time, not before.

## Build inputs the SDK does not carry

Three of the editor's build dependencies are not in `org.freedesktop.Sdk`
25.08, so the manifest supplies them rather than reaching for the host:

- **libclang**, for the bindings `pm-media` generates with bindgen. It comes
  from `org.freedesktop.Sdk.Extension.llvm20`, with `LIBCLANG_PATH` pointing
  at `/usr/lib/sdk/llvm20/lib`.
- **OpenEXR and Imath**. The SDK has `dav1d` and `libturbojpeg` with headers,
  but no OpenEXR at all, and `pm-media` asks pkg-config for it and links
  `OpenEXRCore`. The manifest builds Imath 3.2.3 and OpenEXR 3.5.5 from
  pinned, checksummed releases into `/app`, so the headers, the `.pc` file
  and the library are one version.
- **Bun**, pinned to the version `.github/workflows/native-linux.yml`
  installs, for the `apps/native/js/v4` bundle.

## Toolchain

The build uses the SDK's `rust-stable` extension rather than the
`apps/native/rust-toolchain.toml` pin, because the sandbox has no rustup and
`cargo` does not read a rustup toolchain file. The extension's compiler is the
version the manifest builds with; if it falls below the workspace's minimum
supported Rust version the build stops in `cargo build` rather than producing a
binary. Reproducing the exact 1.96.1 pin belongs to the tarball and AppImage
scripts, which run on a host that has rustup.
