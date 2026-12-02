use anyhow::{Context, Result, bail, ensure};
use pm_kernel::{
    Call, Caller, Command, KernelHandle, LayerCommand, MediaAdmission, MediaBinding, Published,
    Request, WriteBody,
    commands::layers::AddLayer,
    locks::OpenDecision,
    media_archive::Archive,
    persistence::DiskFormat,
    session::{SessionHandle, SessionSource, ShellCall, ShellReply},
};
use pm_model::{Map, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

pub fn profile() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .context("Set XDG_DATA_HOME or HOME to use the editor")?;
    Ok(base.join("powermove/native"))
}

pub async fn attach(kernel: &KernelHandle, profile: PathBuf) -> Result<()> {
    let response = shell(
        kernel,
        ShellCall::AttachLibrary {
            profile,
            format: DiskFormat::V1_3,
            electron_profile: None,
        },
    )
    .await?;
    ensure!(
        matches!(response, ShellReply::Library(OpenDecision::Writable)),
        "The profile is in use or read-only"
    );
    Ok(())
}

pub fn new_project() -> Value {
    pm_model::json::parse(
        r##"{"name":"Untitled","compId":"main","compName":"Composition","w":1280,"h":720,"fps":30,"dur":5,"bg":"#22242B","work":[0,5],"layers":[],"assets":{},"comps":{}}"##,
    ).expect("the default project is valid JSON")
}

pub async fn shell(kernel: &KernelHandle, call: ShellCall) -> Result<ShellReply> {
    Ok(kernel
        .shell(call)
        .await
        .context("The project service stopped")??)
}

pub async fn open(
    kernel: &KernelHandle,
    source: SessionSource,
) -> Result<(SessionHandle, Arc<Published>, Option<String>)> {
    match shell(
        kernel,
        ShellCall::Open {
            id: pm_kernel::new_id("P"),
            source,
            electron_profile: None,
        },
    )
    .await?
    {
        ShellReply::Opened {
            session, decision, ..
        } => {
            let published = kernel
                .published(&session.project)
                .context("The project was not published")?;
            let notice = match decision {
                OpenDecision::AsCopy(reason) => {
                    Some(format!("Opened as a library copy ({reason:?})"))
                }
                OpenDecision::Writable => None,
            };
            Ok((session, published, notice))
        }
        _ => bail!("The project could not be opened"),
    }
}

pub fn transaction(published: &Published, label: &str, commands: Vec<Command>) -> Request {
    Request::new(
        Caller::native(),
        Call::Transact {
            label: Some(label.to_owned()),
            body: WriteBody::Commands(commands),
            expected_revision: Some(published.revision()),
        },
    )
    .with_document(published.snapshot.doc_id)
}

pub fn add_layer(
    kind: &str,
    name: Option<String>,
    time: f64,
    duration: Option<f64>,
    content: Map,
) -> (String, Command) {
    let id = pm_kernel::new_id("L");
    let command = LayerCommand::Add(Box::new(AddLayer {
        id: id.clone(),
        layer_type: kind.into(),
        comp: None,
        name,
        from: None,
        duration,
        content,
        properties: Map::new(),
        color: None,
        index: None,
        parent: None,
        blend: None,
        motion_blur: None,
        visible: None,
        shy: None,
        collapsed: None,
        track: None,
        time,
    }));
    (id, command.into())
}

pub fn import(
    profile: &Path,
    published: &Published,
    path: &Path,
    time: f64,
    index: Option<usize>,
) -> Result<(String, Request)> {
    let name = path
        .file_name()
        .context("Choose a media file")?
        .to_string_lossy();
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .context("The media file has no extension")?
        .to_ascii_lowercase();
    let still = matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff"
    );
    let mime_prefix = if still { "image" } else { "application" };
    let mime = if still {
        format!("{mime_prefix}/{extension}")
    } else {
        "application/octet-stream".into()
    };
    let original = Archive::open(profile)?.retain_path(path, &mime, &AtomicBool::new(false))?;
    let probe = pm_media::probe::probe(&original.path())?.probe;
    let kind = if still && probe.video.is_some() {
        "image"
    } else if probe.video.is_some() {
        "video"
    } else if probe.audio_stream.is_some() {
        "audio"
    } else {
        bail!("Choose a supported image, video or audio file");
    };
    let duration = if still {
        None
    } else {
        probe.duration().filter(|duration| *duration > 0.)
    };
    let width = probe.video.as_ref().map_or(0, |video| video.width);
    let height = probe.video.as_ref().map_or(0, |video| video.height);
    let id = pm_kernel::new_id("A");
    let asset = pm_model::json::parse(
        &serde_json::json!({
            "id": id, "name": name, "kind": kind, "ext": extension, "type": mime,
            "w": width, "h": height, "dur": duration.unwrap_or(0.),
            "size": probe.size, "fingerprint": probe.sampled_fingerprint,
            "hasAudio": probe.audio_stream.is_some(), "originalVersion": original.version()
        })
        .to_string(),
    )?;
    let mut project = published.snapshot.root().context("No project")?.to_value();
    let Value::Object(root) = &mut project else {
        bail!("Invalid project");
    };
    let mut assets = root
        .get("assets")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    assets.insert(id.as_str(), asset);
    root.insert("assets", Value::Object(assets));
    let mut content = Map::new();
    content.insert("asset", Value::from(id.as_str()));
    if width > 0 && height > 0 {
        content.insert("w", Value::Number(width.into()));
        content.insert("h", Value::Number(height.into()));
    }
    if kind == "video" {
        content.insert("embeddedAudio", Value::Bool(probe.audio_stream.is_some()));
    }
    let (layer, mut place) = add_layer(kind, Some(name.into_owned()), time, duration, content);
    if let Command::Layer(LayerCommand::Add(layer)) = &mut place {
        layer.index = index;
    }
    let request = Request::new(
        Caller::native(),
        Call::AdmitMedia(MediaAdmission {
            expected_revision: published.revision(),
            project,
            label: "Import Media".into(),
            bindings: vec![MediaBinding {
                asset: id,
                expected: None,
                original,
                previous: None,
            }],
            place: vec![place],
        }),
    )
    .with_document(published.snapshot.doc_id);
    Ok((layer, request))
}
