//! Linux desktop entry points and profile bootstrap.
use super::{Editor, audio, engine, instance, project, routing};
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{App, AppContext, Bounds, WindowBounds, WindowOptions, px, size};
use pm_kernel::{KernelActor, KernelConfig};
use std::{ffi::OsStr, path::PathBuf};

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
            "Usage: powermove-native [--profile DIRECTORY] [PROJECT.pmv]\n       powermove-native --export PROJECT.pmv OUTPUT.mp4|OUTPUT.png\nSet POWERMOVE_LINUX_SIMPLE_EDITOR=1 to start the simple editor."
        );
        return Ok(());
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
    let profile = match profile {
        Some(profile) => profile,
        None => project::profile()?,
    };
    let path = path.as_deref().map(parse_project_argument).transpose()?;
    let primary = match instance::claim_or_forward(&profile, path.as_deref())? {
        instance::Claim::Primary(primary) => primary,
        instance::Claim::Secondary => return Ok(()),
    };
    let fonts = engine::Fonts::start()?;
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(profile.join("journals")),
        backup_root: Some(profile.join("backups")),
        text: Some(fonts.kernel()),
        ..Default::default()
    });
    let kernel = actor.handle();
    let audio = audio::Audio::new()?;
    let (instance_send, instance_receive) = async_channel::unbounded();
    let listener = primary.receiver();
    std::thread::Builder::new()
        .name("powermove-instance".into())
        .spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                if let Ok(path) = instance::receive(&mut stream)
                    && instance_send.send_blocking(path).is_err()
                {
                    break;
                }
            }
        })
        .context("Could not start the instance listener")?;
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
                let instance_receive = instance_receive.clone();
                cx.spawn(async move |cx| {
                    while let Ok(path) = instance_receive.recv().await {
                        let _ = cx.update(|cx| match path {
                            Some(path) => routing::open_external(path, cx),
                            None => routing::activate_any(cx),
                        });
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
                    cx.new(|cx| {
                        let mut editor = Editor::new(kernel, profile, fonts, audio, cx);
                        window.focus(&editor.focus, cx);
                        routing::install_close_interceptor(window, cx.entity().downgrade(), cx);
                        editor.attach(path.map(pm_kernel::session::SessionSource::File), cx);
                        editor
                    })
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

fn parse_project_argument(path: &std::path::Path) -> Result<PathBuf> {
    let text = path.to_string_lossy();
    if !text.starts_with("file://") {
        return Ok(PathBuf::from(path));
    }
    let url = url::Url::parse(&text).context("The file URI is not valid")?;
    url.to_file_path()
        .map_err(|_| anyhow::anyhow!("The file URI is not a local path"))
}

#[cfg(test)]
mod tests {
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
