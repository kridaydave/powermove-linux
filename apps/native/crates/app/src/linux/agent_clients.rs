//! Linux Settings › Agents › Other Agent Apps. Registration itself stays in
//! `pm-mcp`; this module supplies inspection facts, explicit consent, and the
//! clipboard setup action for the Linux shell.
use gpui::{App, AsyncApp, Context, Global, Window};
use pm_mcp::registration::{Action, Consent, Registration, RegistrationConsent, Review};
use pm_services::surfaces::client_consent::{Answer, ConsentStore, RecordWork, Recorded};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

fn home() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(dev) = std::env::var_os("PM_DEV_AGENT_HOME") {
        return Some(PathBuf::from(dev));
    }
    std::env::var_os("HOME").map(PathBuf::from)
}

pub(crate) fn registration(
    profile: &Path,
    home: &Path,
    applications: &Path,
    executable: PathBuf,
) -> Result<Registration, String> {
    let mut registration = Registration::new(
        home.to_owned(),
        profile.to_owned(),
        executable,
        applications.to_owned(),
    )
    .map_err(|e| e.to_string())?;
    let environment = pm_agents::launch::Environment::current(profile.to_owned(), vec![], vec![]);
    if let Some(claude) = environment.binary(pm_agents::runtime::Runtime::Claude) {
        let vars = BTreeMap::from([("HOME".to_owned(), home.display().to_string())]);
        registration.claude_cli = Some(Arc::new(pm_mcp::registration_cli::NativeClaudeCli::new(
            claude,
            home.to_owned(),
            vars,
        )));
    }
    Ok(registration)
}

fn system(profile: &Path) -> Result<Registration, String> {
    let home = home().ok_or("Powermove’s home folder is unknown.")?;
    let applications = if std::env::var_os("PM_DEV_AGENT_HOME").is_some() && cfg!(debug_assertions)
    {
        home.join("Applications")
    } else {
        PathBuf::from("/Applications")
    };
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    registration(profile, &home, &applications, executable)
}

struct Approved;
impl RegistrationConsent for Approved {
    fn ask(&self, _: &Review) -> pm_mcp::Result<Consent> {
        Ok(Consent::Approved)
    }
}

pub(crate) struct ProfileConsent(pub PathBuf);
impl ConsentStore for ProfileConsent {
    fn record_once(&mut self, key: &str, answer: Answer) -> pm_services::Result<Recorded> {
        let path = self.0.join("agent-clients.json");
        let mut stored: Value = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| json!({}));
        if let Ok(previous) = serde_json::from_value::<Answer>(stored[key].clone()) {
            return Ok(Recorded {
                answer: previous,
                fresh: false,
            });
        }
        stored[key] = serde_json::to_value(answer).unwrap_or_default();
        std::fs::write(&path, stored.to_string())?;
        Ok(Recorded {
            answer,
            fresh: true,
        })
    }
}

pub(crate) fn change(registration: &Registration, id: &str, add: bool) -> Result<String, String> {
    let action = if add {
        Action::Connect
    } else {
        Action::Disconnect
    };
    let plan = registration
        .prepare(id, action)
        .map_err(|e| e.to_string())?;
    let applied = registration
        .apply(plan, Some(&Approved))
        .map_err(|e| e.to_string())?;
    Ok(if add { applied.next } else { "Removed.".into() })
}

struct Clients {
    profile: PathBuf,
    info: Value,
    notes: BTreeMap<String, String>,
    busy: Option<String>,
    revision: u64,
}
impl Global for Clients {}

pub(crate) fn init(profile: PathBuf, cx: &mut App) {
    if cx.has_global::<Clients>() {
        return;
    }
    cx.set_global(Clients {
        profile,
        info: Value::Null,
        notes: BTreeMap::new(),
        busy: None,
        revision: 1,
    });
    refresh(cx);
}

pub(crate) fn refresh(cx: &mut App) {
    let profile = cx.global::<Clients>().profile.clone();
    let task = cx
        .background_executor()
        .spawn(async move { system(&profile).map(|registration| registration.inspect()) });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let info = task.await;
        cx.update(|cx| {
            let clients = cx.global_mut::<Clients>();
            match info {
                Ok(info) => clients.info = info,
                Err(error) => {
                    clients.info = Value::Null;
                    clients.notes.insert("other".into(), error);
                }
            }
            changed(cx);
        });
    })
    .detach();
}

fn changed(cx: &mut App) {
    cx.global_mut::<Clients>().revision += 1;
    cx.defer(super::routing::publish_agent_client_facts);
}

pub(crate) fn fact(cx: &App) -> Value {
    let Some(clients) = cx.try_global::<Clients>() else {
        return Value::Null;
    };
    json!({"revision":clients.revision,"clients":clients.info["clients"],"notes":clients.notes,"busy":clients.busy})
}

/// Every mutation is explicitly confirmed in a keyboard-operable platform
/// prompt before a client config is written. Claude Desktop's answer is also
/// recorded in the profile before registration runs.
pub(crate) fn request(id: String, add: bool, window: &mut Window, cx: &mut Context<super::Editor>) {
    if !cx.has_global::<Clients>() || cx.global::<Clients>().busy.is_some() {
        return;
    }
    let client = cx.global::<Clients>().info["clients"]
        .as_array()
        .and_then(|clients| {
            clients
                .iter()
                .find(|client| client["id"].as_str() == Some(id.as_str()))
                .cloned()
        })
        .unwrap_or_else(|| json!({"name": id.clone()}));
    let name = client["name"].as_str().unwrap_or(id.as_str());
    let (title, detail, confirm) = if add {
        (
            format!("Add Powermove to {name}?"),
            format!(
                "{name} can then use Powermove’s tools. Powermove changes only its own entry in {name}’s settings."
            ),
            "Add Powermove",
        )
    } else {
        (
            format!("Remove Powermove from {name}?"),
            format!("Powermove removes only its own entry from {name}’s settings."),
            "Remove Powermove",
        )
    };
    let answer = window.prompt(
        gpui::PromptLevel::Warning,
        &title,
        Some(&detail),
        &[confirm, "Cancel"],
        cx,
    );
    let handle = window.window_handle();
    cx.spawn(async move |editor, cx| {
        let accepted = answer.await.ok() == Some(0);
        let _ = handle.update(cx, |_, _, cx| {
            editor.update(cx, |_, cx| {
                if add && id == "claude-desktop" {
                    let profile = cx.global::<Clients>().profile.clone();
                    let answer = if accepted {
                        Answer::Added
                    } else {
                        Answer::Declined
                    };
                    let _ = RecordWork {
                        ticket: pm_services::surfaces::Flight::default().start(),
                        answer,
                    }
                    .run(&mut ProfileConsent(profile));
                }
                if accepted {
                    run(id, add, cx);
                }
            })
        });
    })
    .detach();
}

fn run(id: String, add: bool, cx: &mut App) {
    let clients = cx.global_mut::<Clients>();
    clients.busy = Some(id.clone());
    let profile = clients.profile.clone();
    changed(cx);
    let task = cx.background_executor().spawn({
        let id = id.clone();
        async move { system(&profile).and_then(|registration| change(&registration, &id, add)) }
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let note = task.await.unwrap_or_else(|error| error);
        cx.update(|cx| {
            let clients = cx.global_mut::<Clients>();
            clients.busy = None;
            clients.notes.insert(id, note);
            refresh(cx);
        });
    })
    .detach();
}

pub(crate) fn copy_setup(cx: &mut App) {
    let registered = cx
        .try_global::<Clients>()
        .and_then(|clients| system(&clients.profile).ok())
        .and_then(|registration| {
            registration.inspect()["command"]
                .as_str()
                .map(str::to_owned)
        })
        .map(PathBuf::from);
    let executable = match registered.or_else(|| std::env::current_exe().ok()) {
        Some(executable) => executable,
        None => return,
    };
    let text = serde_json::to_string_pretty(&json!({"mcpServers":{"powermove":{
        "command": executable,
        "args": [pm_services::surfaces::agent_clients::MCP_FLAG]
    }}}))
    .unwrap_or_default();
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    if cx.has_global::<Clients>() {
        cx.global_mut::<Clients>()
            .notes
            .insert("other".into(), "Copied.".into());
        changed(cx);
    }
}
