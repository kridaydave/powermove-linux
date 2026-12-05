# Flatpak packaging

`com.powermove.native.yml` is Powermove's Flatpak manifest. It builds the
release editor and GLSL compiler from this tree, builds the FFmpeg the editor
links and spawns, and installs the desktop entry, AppStream metadata, MIME type
and hicolor icons from `apps/native/packaging/linux`.

```sh
flatpak remote-add --user --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak-builder --user --install --install-deps-from=flathub --force-clean build-dir com.powermove.native.yml
flatpak run com.powermove.native
```

`--install-deps-from=flathub` pulls the runtime the first build needs:
`org.freedesktop.Platform` and `org.freedesktop.Sdk` 25.08 with the
`rust-stable` and `llvm20` extensions. Adding the remote alone installs
nothing, and `--install` on its own installs only the finished application.
Installing the manifest is per-user, so nothing here needs root. The bundle it produces is a packaging
input only: this repository publishes no Flatpak bundle, no tag and no update
channel from it.

## What it does not vendor

The runtime provides glibc, Wayland and X11 client libraries, libxkbcommon,
fontconfig, Mesa (Vulkan and GL), libva, ALSA and PipeWire. The manifest ships
no copy of any of them, so the distribution dependencies in
[`docs/native/linux.md`](../../../../../docs/native/linux.md#linux-packages) remain
the list of what the tarball and AppImage need. The one library the manifest
builds itself is FFmpeg, because the editor links the AV* libraries it was
compiled against and spawns the matching `ffmpeg`/`ffprobe`.

## Sandbox decisions

### File access: the document portal, not the home directory

The manifest grants no `--filesystem` path. Open, Save and Export go through
the `org.freedesktop.portal.FileChooser` portal that GPUI's Linux host already
calls, and the portal hands the sandbox document paths under
`$XDG_RUNTIME_DIR/doc` that stay readable while the document is open.

What breaks: an absolute path outside anything granted — a project opened by
path from a shell, a recently used entry pointing into `$HOME`, media beside a
project whose folder the portal never granted — is unreadable inside the
sandbox. A distributor who wants the wider access trades the sandbox for it
explicitly, for example `--filesystem=home`, and says so; the manifest does not.

#### A dropped file is not a granted file

Dropping a file from a file manager onto the window is not a chooser open. The
Wayland drop path reads the `text/uri-list` the source offers and never asks the
FileChooser portal or redeems a portal FileTransfer offer, so the dropped URI
carries no document grant and the file is unreadable inside the sandbox. Opening
the same file through the app's chooser works. Portal-aware drops are not
implemented here; until they are, this is the case to name rather than let a
drop fail without explanation.

### Project locks: the two installations do not share one

`pm_kernel::locks::lock_project` picks the lock from the volume a project sits
on, not from who is opening it:

- a recognised local filesystem (ext4, btrfs, xfs, f2fs, tmpfs) takes an `flock`
  in the per-user lock root, named by the project folder's device and inode plus
  the file name;
- anything else — FUSE, a network mount, any filesystem that check does not know
  — takes the record lock beside the project, `project.pmvlock`, carrying a pid
  and a heartbeat.

The document portal exposes a chosen project through FUSE. So the same project
opened through the chooser inside the Flatpak and opened natively by path on
ext4 takes two different locks, and neither installation excludes the other:
both can believe they hold the file exclusively. A writable chooser grant buys
access, not mutual exclusion. Do not run the two on one project at the same
time, and do not read this packaging as protecting a project from a second
writer until the lock is derived from something both paths agree on.

If the portal mount does not allow the sibling `.pmvlock` to be created,
`lock_project` returns an error and the open falls back to
`OpenDecision::AsCopy` with `CopyReason::UncertainLock`: the project opens as a
copy rather than writable, which is the safe outcome and also what catches a
path with no grant.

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

What breaks: `--device=dri` already carries the NVIDIA control, UVM and
numbered GPU nodes when a matching driver extension is installed for the
runtime, so `--device=all` is neither needed nor asked for. A machine that has
only the proprietary driver and no matching extension falls back to the
runtime's software Vulkan (lavapipe) instead of hardware. GPU behaviour is the
same surface described in
[`docs/native/linux.md`](../../../../../docs/native/linux.md#gpu-and-playback-diagnostics).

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
[`docs/native/linux.md`](../../../../../docs/native/linux.md#linux-packages) says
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
PipeWire's PulseAudio compatibility server. Screen and window capture is not
granted yet, and when it lands it needs no filesystem grant for the host socket:
`org.freedesktop.portal.ScreenCast`'s `OpenPipeWireRemote` returns a file
descriptor already authorised for the sandbox, and a capture client connects to
that descriptor rather than opening `$XDG_RUNTIME_DIR/pipewire-0` itself.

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
