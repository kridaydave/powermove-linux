//! Linux desktop entry points and profile bootstrap.
use super::{Editor, audio, engine, instance, project, routing};
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{App, AppContext, Bounds, WindowBounds, WindowOptions, px, size};
use pm_kernel::{KernelActor, KernelConfig};
use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Serve the profile's tools over stdin/stdout as a headless host, the way the
/// `powermove-mcp` helper does: one host, no window and no second kernel. A
/// run's grant token, when one is supplied, scopes the tools to that run.
fn serve_headless(profile: PathBuf, agent_run: Option<String>) -> Result<()> {
    let exports = profile.join("exports");
    let host = Arc::new(Mutex::new(pm_mcp::Automation::new(profile, exports)?));
    let mut session = pm_mcp::McpSession::new(host.clone());
    if let Some(token) = &agent_run {
        session.set_agent_run(token);
    }
    let served = pm_mcp::transport::serve_stdio(io::stdin().lock(), io::stdout().lock(), session);
    host.lock()
        .map_err(|_| anyhow::anyhow!("The headless host stopped"))?
        .close_headless()?;
    served.map_err(Into::into)
}

fn backup_maintenance(profile: &std::path::Path) {
    match pm_kernel::project_io::confirm_backup_moves(&profile.join("backups")) {
        Ok(paths) if !paths.is_empty() => {
            let paths: Vec<String> = paths
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            eprintln!(
                "Storage cleanup: {} backup(s) still await durable confirmation: {}",
                paths.len(),
                paths.join(", ")
            );
            crate::diag::line(serde_json::json!({
                "backupConfirmationPending": paths,
            }));
        }
        Ok(_) => {}
        Err(error) => eprintln!("Storage cleanup: backups could not be checked: {error}"),
    }
}

fn start_backup_maintenance(profile: &std::path::Path) {
    let profile = profile.to_owned();
    if let Err(error) = std::thread::Builder::new()
        .name("powermove-backup-maintenance".into())
        .spawn(move || backup_maintenance(&profile))
    {
        eprintln!("Storage cleanup: the backup maintenance worker did not start: {error}");
    }
}

fn launch_path(arg: &OsStr) -> Result<PathBuf> {
    let Some(text) = arg.to_str() else {
        return Ok(PathBuf::from(arg));
    };
    if text.contains("://") {
        let url = url::Url::parse(text).context("Invalid project URI")?;
        ensure!(
            url.scheme() == "file",
            "Open a local file path or file:// URI"
        );
        return url
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("Invalid file:// URI"));
    }
    Ok(PathBuf::from(arg))
}

pub fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(debug_assertions)]
    if args.len() == 1 && args[0] == "--acceptance-keyboard" {
        return super::acceptance::run();
    }
    if args.first().is_some_and(|arg| arg == "--help") {
        println!(
            "Usage: powermove-native [--profile DIRECTORY] [PROJECT.pmv]\n       powermove-native --export PROJECT.pmv OUTPUT.mp4|OUTPUT.png\n       powermove-native --powermove-mcp --profile DIRECTORY [--agent-run RUN]\nSet POWERMOVE_LINUX_SIMPLE_EDITOR=1 to start the simple editor."
        );
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--powermove-mcp") {
        // The editor's tool server for one agent run: stdin and stdout carry
        // that run's MCP traffic to the running app's host, exactly as the
        // macOS entry point does, so the launched command stays the app
        // executable and the per-run grant token arrives with `--agent-run`.
        let mut profile = None;
        let mut agent_run = None;
        let mut index = 0;
        while index < args.len() {
            if args[index] == "--powermove-mcp" {
            } else if args[index] == "--profile" {
                index += 1;
                profile = Some(PathBuf::from(
                    args.get(index).context("--profile needs a directory")?,
                ));
            } else if args[index] == "--agent-run" {
                index += 1;
                agent_run = Some(
                    args.get(index)
                        .context("--agent-run needs a run id")?
                        .to_string_lossy()
                        .into_owned(),
                );
            } else {
                bail!("Use powermove-native --help for supported arguments");
            }
            index += 1;
        }
        let profile = project::resolve(profile)?;
        if pm_mcp::transport::has_running_host(&profile)? {
            return std::thread::spawn(move || pm_mcp::transport::proxy_stdio(&profile, agent_run))
                .join()
                .map_err(|_| anyhow::anyhow!("MCP proxy panicked"))?
                .map_err(Into::into);
        }
        // Nothing is running to proxy to: this process is the headless host
        // for the profile, serving the same tools a running editor does.
        return serve_headless(profile, agent_run);
    }
    if args.first().is_some_and(|arg| arg == "--export") {
        ensure!(
            args.len() == 3,
            "Usage: powermove-native --export PROJECT.pmv OUTPUT.mp4|OUTPUT.png"
        );
        let out = engine::export_file(args[1].as_ref(), PathBuf::from(&args[2]))?;
        println!("{}", out.display());
        return Ok(());
    }

    let mut args = args.into_iter();
    let mut shared_workspace =
        std::env::var_os("POWERMOVE_LINUX_SIMPLE_EDITOR").is_none_or(|value| value != "1");
    let mut profile = None;
    let mut path = None;
    while let Some(arg) = args.next() {
        if arg == "--workspace-preview" {
            shared_workspace = true;
        } else if arg == "--profile" {
            profile = Some(PathBuf::from(
                args.next().context("--profile needs a directory")?,
            ));
        } else if arg.as_encoded_bytes().starts_with(b"--") || path.is_some() {
            bail!("Use powermove-native --help for supported arguments");
        } else {
            path = Some(launch_path(&arg)?);
        }
    }
    let profile = project::resolve(profile)?;
    let path = path.as_deref().map(parse_project_argument).transpose()?;
    let activation_token = std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .filter(|token| !token.is_empty());
    let primary = if shared_workspace {
        match instance::claim_or_forward(&profile, path.as_deref(), activation_token.as_deref())? {
            instance::Claim::Primary(primary) => Some(primary),
            instance::Claim::Secondary => return Ok(()),
        }
    } else {
        None
    };
    start_backup_maintenance(&profile);
    let fonts = engine::Fonts::start()?;
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(profile.join("journals")),
        backup_root: Some(profile.join("backups")),
        text: Some(fonts.kernel()),
        ..Default::default()
    });
    let kernel = actor.handle();
    let audio = audio::Audio::new()?;
    let mut instance_receive = None;
    if shared_workspace {
        let (instance_send, receive) = async_channel::unbounded();
        let listener = primary
            .as_ref()
            .expect("shared workspace has a primary instance")
            .receiver();
        std::thread::Builder::new()
            .name("powermove-instance".into())
            .spawn(move || {
                while let Ok((mut stream, _)) = listener.accept() {
                    match instance::receive(&mut stream) {
                        Ok(request) => {
                            let (ack, wait) = std::sync::mpsc::channel();
                            if instance_send.send_blocking((request, ack)).is_err() {
                                break;
                            }
                            let accepted = wait
                                .recv_timeout(std::time::Duration::from_secs(4))
                                .unwrap_or_else(|_| {
                                    Err("The running Powermove instance timed out".into())
                                });
                            let _ = instance::write_ack(&mut stream, accepted);
                        }
                        Err(_) => {
                            let _ = instance::write_ack(
                                &mut stream,
                                Err("The launch request was not valid".into()),
                            );
                        }
                    }
                }
            })
            .context("Could not start the instance listener")?;
        instance_receive = Some(receive);
    }
    let window_error = std::rc::Rc::new(std::cell::RefCell::new(None));
    let launch = pm_shell::linux::run({
        let fonts = fonts.render();
        let error_out = window_error.clone();
        move |cx: &mut App| {
            cx.set_gpu_requirements(Box::new(engine::preview_device_requirements()));
            if shared_workspace {
                cx.set_global(routing::Router::new(
                    kernel.clone(),
                    profile.clone(),
                    fonts.clone(),
                    audio.clone(),
                ));
                cx.on_window_closed(|cx, id| routing::window_closed(id, cx))
                    .detach();
                let instance_receive = instance_receive
                    .clone()
                    .expect("shared workspace has an instance receiver");
                let instance_kernel = kernel.clone();
                let instance_profile = profile.clone();
                cx.spawn(async move |cx| {
                    while let Ok((request, ack)) = instance_receive.recv().await {
                        let kernel = instance_kernel.clone();
                        let profile = instance_profile.clone();
                        cx.spawn(async move |cx| {
                            let result =
                                route_forwarded_request(request, &kernel, &profile, cx).await;
                            let _ = ack.send(result);
                        })
                        .detach();
                    }
                })
                .detach();
            }
            let bounds = Bounds::centered(None, size(px(1190.), px(770.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some(pm_shell::linux::APP_ID.into()),
                ..Default::default()
            };
            let opened = if shared_workspace {
                routing::open_initial(path, cx)
            } else {
                cx.open_window(options, |window, cx| {
                    window.set_window_title("Powermove");
                    let editor = cx.new(|cx| {
                        let mut editor = Editor::new(kernel, profile, fonts, audio, cx);
                        window.focus(&editor.focus, cx);
                        routing::install_close_interceptor(window, cx.entity().downgrade(), cx);
                        cx.observe_window_activation(window, |editor, window, cx| {
                            if !window.is_window_active() {
                                editor.nudge_focus_lost(cx);
                            }
                        })
                        .detach();
                        editor.attach(path.map(pm_kernel::session::SessionSource::File), cx);
                        editor
                    });
                    editor
                })
                .map(|_| ())
            };
            if let Err(problem) = opened {
                *error_out.borrow_mut() = Some(problem);
                cx.quit();
            }
        }
    });
    actor.shutdown();
    launch?;
    if let Some(error) = window_error.borrow_mut().take() {
        return Err(error);
    }
    Ok(())
}

async fn route_forwarded_request(
    request: instance::Request,
    kernel: &pm_kernel::KernelHandle,
    profile: &std::path::Path,
    cx: &mut gpui::AsyncApp,
) -> std::result::Result<(), String> {
    ensure_forwarded_live(&request, "before routing")?;
    if request.path.is_some() && project::attachment_unready(profile) {
        let retry = project::attachment(kernel, profile);
        let waiting = cx.background_spawn(async move { retry.wait() });
        if let Err(error) = waiting.await {
            return Err(error.to_string());
        }
        ensure_forwarded_live(&request, "while waiting for the project library")?;
    }
    cx.update(|cx| {
        routing::attachment_ready(cx);
        route_forwarded_after_retry(request, |request| match request.path {
            Some(path) => routing::open_external(path, request.activation_token.as_deref(), cx),
            None => routing::activate_any(request.activation_token.as_deref(), cx),
        })
    })
}

fn ensure_forwarded_live(
    request: &instance::Request,
    phase: &str,
) -> std::result::Result<(), String> {
    if request.expired() {
        return Err(format!("The launch request expired {phase}"));
    }
    Ok(())
}

fn route_forwarded_after_retry(
    request: instance::Request,
    route: impl FnOnce(instance::Request) -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    ensure_forwarded_live(&request, "while waiting for the project library")?;
    route(request)
}

fn route_forwarded(
    request: instance::Request,
    route: impl FnOnce(instance::Request) -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    ensure_forwarded_live(&request, "before routing")?;
    route(request)
}

fn parse_project_argument(path: &std::path::Path) -> Result<PathBuf> {
    let text = path.to_string_lossy();
    let path = if text.starts_with("file://") {
        let url = url::Url::parse(&text).context("The file URI is not valid")?;
        url.to_file_path()
            .map_err(|_| anyhow::anyhow!("The file URI is not a local path"))?
    } else {
        PathBuf::from(path)
    };
    Ok(project::absolute_file_path(&path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_forwarded_requests_are_dropped_before_routing() {
        let expired = instance::Request {
            path: None,
            activation_token: None,
            deadline_ms: 0,
        };
        let mut routed = false;
        let result = route_forwarded(expired, |_| {
            routed = true;
            Ok(())
        });
        assert!(result.is_err());
        assert!(!routed);

        let live = instance::Request {
            path: None,
            activation_token: None,
            deadline_ms: u64::MAX,
        };
        let result = route_forwarded(live, |_| {
            routed = true;
            Ok(())
        });
        assert_eq!(result, Ok(()));
        assert!(routed);
    }

    #[test]
    fn expired_forwarded_requests_are_dropped_after_the_attachment_retry() {
        let expired = instance::Request {
            path: Some(std::path::PathBuf::from("/tmp/project.pmv")),
            activation_token: None,
            deadline_ms: 0,
        };
        let mut routed = false;
        let result = route_forwarded_after_retry(expired, |_| {
            routed = true;
            Ok(())
        });
        assert_eq!(
            result,
            Err("The launch request expired while waiting for the project library".into())
        );
        assert!(!routed);
    }

    #[test]
    fn startup_backup_maintenance_never_deletes_backups() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("backups").join("project");
        std::fs::create_dir_all(&project).unwrap();
        let backups: Vec<PathBuf> = (0..12)
            .map(|index| {
                let backup = project.join(format!("2026-10-31T23-38-05-{index:03}Z.pmv"));
                std::fs::write(&backup, b"backup").unwrap();
                backup
            })
            .collect();
        backup_maintenance(dir.path());
        assert!(backups.iter().all(|backup| backup.is_file()));
    }

    #[test]
    fn relative_project_arguments_are_absolutized_before_use() {
        let absolute = parse_project_argument(std::path::Path::new("relative.pmv")).unwrap();
        assert!(absolute.is_absolute());
        assert_eq!(
            absolute,
            project::absolute_file_path(&std::env::current_dir().unwrap().join("relative.pmv"))
        );
    }

    #[test]
    fn file_uri_project_arguments_are_absolutized_before_use() {
        let target = std::env::current_dir().unwrap().join("uri project.pmv");
        let uri = url::Url::from_file_path(&target).unwrap();
        let absolute = parse_project_argument(std::path::Path::new(uri.as_str())).unwrap();
        assert_eq!(absolute, project::absolute_file_path(&target));
    }
}

#[cfg(test)]
mod launch_path_tests {
    use super::launch_path;
    use std::{ffi::OsStr, path::PathBuf};

    #[test]
    fn launch_paths_accept_paths_and_file_uris() {
        assert_eq!(
            launch_path(OsStr::new("/tmp/example.pmv")).unwrap(),
            PathBuf::from("/tmp/example.pmv")
        );
        assert_eq!(
            launch_path(OsStr::new("file:///tmp/example%20project.pmv")).unwrap(),
            PathBuf::from("/tmp/example project.pmv")
        );
    }

    #[test]
    fn launch_paths_refuse_non_file_uris() {
        assert!(launch_path(OsStr::new("https://example.com/example.pmv")).is_err());
    }
}
