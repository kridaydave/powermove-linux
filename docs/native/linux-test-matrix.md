# Linux input and layout test matrix

Manual checks run in a Wayland session (niri, `wayland-1`) with Xwayland
available on `:0`, using a debug build and throwaway profiles under `/tmp`.
"Implemented" rows have code-level or targeted test coverage but still need a
repeat manual pass with a pointer automation driver.

| Area | Check | Result | Notes |
| --- | --- | --- | --- |
| Launch | Wayland workspace opens a project | Pass | The dock, viewer, timeline and panels render. |
| Launch | X11/Xwayland workspace opens a project | Pass | `env -u WAYLAND_DISPLAY DISPLAY=:0`; the X11 window is created and mapped. |
| Import | File picker import of an MP4 | Pass | The asset imports, places at the playhead, renders in the viewer and appears in the timeline. |
| Thumbnails | Project grid thumbnail for imported video | Pass after fix | A 320×180 cache PNG is written under `<profile>/media-cache/media-thumbnails/` and drawn on the card. |
| Thumbnails | Embedded media in `portable-media.pmv` | Existing failure | The fixture's embedded `Synthetic.png` still reports **Media unavailable**; this is a media-resolution issue separate from poster generation. |
| File drops | Project panel receives file paths in its documented `public.file-url` shape | Pass (unit) | `linux::panel_view::tests::a_file_drop_carries_paths_under_the_key_the_project_panel_reads`. |
| File drops | Multi-file, folder, sequence and SVG admission | Implemented; manual pass pending | Linux now routes batches to the shared `Builtins::import_media` importer rather than taking only the first path. Pointer-driven file-manager DnD still needs verification. |
| File drops | Project item dragged inside Project or to timeline | Implemented; manual pass pending | Same-panel item drops now reach the panel's `drop` activation; timeline item placement was already wired. |
| Clipboard | Copy/paste a selected video layer with Ctrl+C/Ctrl+V | Pass | Paste creates `clip.mp4 2` on the timeline; the system clipboard receives only a non-project marker. |
| Clipboard | Copy/paste selected keyframes | Implemented; manual pass pending | Timeline `CopyKeys` now feeds the Linux application clipboard and paste uses the timeline's own paste plan. |
| Clipboard | Text copy/paste in panel fields and to/from other apps | Existing implementation; smoke pending | `panel_input.rs` owns Ctrl+C/X/V and selection editing. |
| IME | Real ibus/fcitx5 composition | Not run | `ibus-daemon` is installed but was not running in the test session. The existing Wayland input-method protocol implementation remains the covered path. |
| Small layout | 1024×640 | Pass with notes | Project, viewer, timeline, Properties and Effects remain docked and scrollable; viewer transport controls are crowded. |
| Small layout | 800×600 | Failure, out of this lane | The shell keeps panels docked, but the Viewer panel's transport/time controls overlap or clip. Viewer chrome is owned by the viewer-tools lane. |
| Workspace layout | Store reads/writes | Implemented; manual restart pass pending | Linux now exposes the kernel workspace store to the shell and sends shell workspace writes back to the kernel, matching macOS. |

Evidence from the manual pass is not committed to the repository. In the
worker environment it was kept under `/tmp/pm-a5a6/`.
