//! Portable command routing facts shared by the desktop session and Linux.
//!
//! The matrix maps a shipped command name and its args to the seam that owns
//! it. It is deliberately small and total: platform controllers keep their UI
//! side effects, but playback/navigation commands reach the same transport or
//! timeline destination on every desktop platform.

use pm_engine_service::transport::ShuttleKey;
use pm_protocol::{clock::TransportCommand, common::PlaybackRate};

/// Playback and navigation commands whose destination is the viewer runtime
/// or the composition playhead.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PlaybackRoute {
    Transport(TransportCommand),
    GotoStart,
    GotoEnd,
}

/// The transport/navigation command matrix. `running` is the controller's
/// playback state; it only decides whether Space pauses or starts a run.
pub(crate) fn playback(
    name: &str,
    args: &[serde_json::Value],
    running: bool,
) -> Option<PlaybackRoute> {
    match name {
        "play" => Some(PlaybackRoute::Transport(if running {
            TransportCommand::Pause
        } else {
            TransportCommand::Play {
                rate: PlaybackRate::NORMAL,
            }
        })),
        "prevFrame" => Some(PlaybackRoute::Transport(TransportCommand::Step {
            frames: -1,
        })),
        "nextFrame" => Some(PlaybackRoute::Transport(TransportCommand::Step {
            frames: 1,
        })),
        "stepFrames" => Some(PlaybackRoute::Transport(TransportCommand::Step {
            frames: args.first().and_then(|v| v.as_i64()).unwrap_or(1) as i32,
        })),
        "gotoStart" => Some(PlaybackRoute::GotoStart),
        "gotoEnd" => Some(PlaybackRoute::GotoEnd),
        _ => None,
    }
}

/// Window and tab commands the shell understands by name. Linux has no OS tab
/// groups; availability stays false there for the tab-model-only rows while
/// this shared matrix keeps the names explicit rather than dead strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowRoute {
    NewWindow,
    NewTab,
    CloseWindow,
    CloseTab,
    NextTab,
    PreviousTab,
    MoveTabToNewWindow,
    MergeAllWindows,
    ToggleTabOverview,
    Miniaturize,
    Zoom,
    FullScreen,
}

pub(crate) fn window(name: &str) -> Option<WindowRoute> {
    Some(match name {
        "newWindow" => WindowRoute::NewWindow,
        "newTab" => WindowRoute::NewTab,
        "closeWindow" => WindowRoute::CloseWindow,
        "closeTab" => WindowRoute::CloseTab,
        "nextTab" => WindowRoute::NextTab,
        "previousTab" => WindowRoute::PreviousTab,
        "moveTabToNewWindow" => WindowRoute::MoveTabToNewWindow,
        "mergeAllWindows" => WindowRoute::MergeAllWindows,
        "toggleTabOverview:" => WindowRoute::ToggleTabOverview,
        "performMiniaturize:" => WindowRoute::Miniaturize,
        "performZoom:" => WindowRoute::Zoom,
        "toggleFullScreen:" => WindowRoute::FullScreen,
        _ => return None,
    })
}

/// One portable command-dispatch row. Controllers execute the variant through
/// their own surface/window glue; kernel and runtime destinations are fixed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CommandRoute {
    Playback(PlaybackRoute),
    Shuttle(ShuttleKey),
    ToggleLoop,
    ToggleSkimming,
    ToggleAudioSkimming,
    WorkAreaSet {
        start: Option<f64>,
        end: Option<f64>,
    },
    Layer(crate::layer_commands::Route),
    Window(WindowRoute),
    Viewer(crate::viewer_model::Action),
}

/// The kernel edit `workArea.set` carries, shared by the interactive matrix
/// and the agent command planner.
pub(crate) fn work_area_set_command(start: Option<f64>, end: Option<f64>) -> pm_kernel::Command {
    pm_kernel::CompCommand::SetWorkArea {
        comp: None,
        start,
        end,
    }
    .into()
}

/// The shared command matrix for timeline, playback, layer-planner and
/// window/tab commands. Layer routing itself lives in `layer_commands` because
/// the planner owns command availability; this matrix composes those routes
/// with the runtime/window rows instead of each platform matching strings alone.
pub(crate) fn route(name: &str, args: &[serde_json::Value], running: bool) -> Option<CommandRoute> {
    if let Some(key) = crate::shuttle::key(name, args) {
        return Some(CommandRoute::Shuttle(key));
    }
    if let Some(route) = playback(name, args, running) {
        return Some(CommandRoute::Playback(route));
    }
    match name {
        "toggleLoop" => return Some(CommandRoute::ToggleLoop),
        "toggleSkimming" => return Some(CommandRoute::ToggleSkimming),
        "toggleAudioSkimming" => return Some(CommandRoute::ToggleAudioSkimming),
        "workArea.set" => {
            return Some(CommandRoute::WorkAreaSet {
                start: args.first().and_then(|v| v.as_f64()),
                end: args.get(1).and_then(|v| v.as_f64()),
            });
        }
        _ => {}
    }
    if let Some(route) = crate::layer_commands::route(name, args) {
        return Some(CommandRoute::Layer(route));
    }
    if let Some(action) = crate::viewer_model::command_action(name)
        .or_else(|| crate::viewer_model::output_command_action(name, args))
    {
        return Some(CommandRoute::Viewer(action));
    }
    window(name).map(CommandRoute::Window)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer_commands::Route;

    fn transport(
        name: &str,
        args: &[serde_json::Value],
        running: bool,
    ) -> Option<TransportCommand> {
        match playback(name, args, running)? {
            PlaybackRoute::Transport(command) => Some(command),
            _ => None,
        }
    }

    #[test]
    fn playback_rows_reach_the_same_transport_commands() {
        assert_eq!(
            transport("play", &[], false),
            Some(TransportCommand::Play {
                rate: PlaybackRate::NORMAL
            })
        );
        assert_eq!(transport("play", &[], true), Some(TransportCommand::Pause));
        assert_eq!(
            transport("prevFrame", &[], false),
            Some(TransportCommand::Step { frames: -1 })
        );
        assert_eq!(
            transport("nextFrame", &[], false),
            Some(TransportCommand::Step { frames: 1 })
        );
        assert_eq!(
            transport("stepFrames", &[serde_json::json!(12)], false),
            Some(TransportCommand::Step { frames: 12 })
        );
        assert_eq!(
            playback("gotoStart", &[], false),
            Some(PlaybackRoute::GotoStart)
        );
        assert_eq!(
            playback("gotoEnd", &[], false),
            Some(PlaybackRoute::GotoEnd)
        );
    }

    #[test]
    fn matrix_composes_shuttle_layer_work_area_and_window_rows() {
        assert_eq!(
            route("shuttleForward", &[], false),
            Some(CommandRoute::Shuttle(ShuttleKey::L))
        );
        assert_eq!(
            route("workIn", &[], false),
            Some(CommandRoute::Layer(Route::Timeline {
                frames: None,
                shift: false
            }))
        );
        assert_eq!(
            route("copyLayers", &[], false),
            Some(CommandRoute::Layer(Route::Copy { cut: false }))
        );
        assert_eq!(
            route("pasteLayers", &[], false),
            Some(CommandRoute::Layer(Route::Paste))
        );
        assert_eq!(
            route(
                "workArea.set",
                &[serde_json::json!(1), serde_json::json!(3)],
                false
            ),
            Some(CommandRoute::WorkAreaSet {
                start: Some(1.),
                end: Some(3.)
            })
        );
        assert!(matches!(
            work_area_set_command(Some(1.), Some(3.)),
            pm_kernel::Command::Comp(pm_kernel::CompCommand::SetWorkArea {
                comp: None,
                start: Some(1.),
                end: Some(3.)
            })
        ));
        assert_eq!(
            route("toggleLoop", &[], false),
            Some(CommandRoute::ToggleLoop)
        );
        assert_eq!(
            route("nextTab", &[], false),
            Some(CommandRoute::Window(WindowRoute::NextTab))
        );
        assert_eq!(
            route("viewer.safeAreas", &[], false),
            Some(CommandRoute::Viewer(crate::viewer_model::Action::SafeAreas))
        );
        assert_eq!(
            route("viewer.guides", &[], false),
            Some(CommandRoute::Viewer(crate::viewer_model::Action::Guides))
        );
        assert_eq!(
            route("viewer.grid", &[], false),
            Some(CommandRoute::Viewer(crate::viewer_model::Action::Grid))
        );
        assert_eq!(
            route("viewer.output", &[serde_json::json!("sdr")], false),
            Some(CommandRoute::Viewer(crate::viewer_model::Action::Output(
                crate::viewer_model::OutputMode::Sdr
            )))
        );
        assert_eq!(route("notACommand", &[], false), None);
    }
}
