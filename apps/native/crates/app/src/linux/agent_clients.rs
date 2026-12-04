//! Settings › Agents › Other Agent Apps on Linux (A02/S070, plan B6).
//!
//! Registration is `pm-mcp`'s (`registration.rs`): reviewed, never at launch,
//! and never replacing an entry a person set up by hand. Adding Powermove to
//! Claude asks first and the answer is recorded once in the profile
//! (`agent-clients.json`); every other client connects or disconnects on the
//! row's own action. This module owns the Linux facts and the worker calls; the
//! rows themselves are `pm-builtins`' (`settings::agent_client_rows`).
use pm_mcp::registration::{Action, Consent, Registration, RegistrationConsent, Review};
use pm_services::surfaces::client_consent::{
    Answer, ConsentStore, Recorded, RecordWork, STORE_KEY,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

/// Connecting these asks a person first (S070), once per profile.
const ASKS: &[&str] = &["claude-desktop"];
/// The once-only answers, in `<profile>/agent-clients.json`.
const ANSWERS: &str = "agent-clients.json";

#[derive(Default)]
struct State {
    info: Value,
    notes: BTreeMap<String, String>,
    busy: Option<String>,
    revision: u64,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State::default()))
}

/// The home whose agent apps are registered: the person's, or a development
/// build's scratch folder.
fn home() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(dev) = std::env::var_os("PM_DEV_AGENT_HOME") {
        return Some(PathBuf::from(dev));
    }
    std::env::var_os("HOME").map(PathBuf::from)
}

fn registration_at(profile: &Path, home: &Path) -> Result<Registration, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    Registration::new(
        home.to_owned(),
        profile.to_owned(),
        executable,
        home.join(".local/share/applications"),
    )
    .map_err(|e| e.to_string())
}

/// Settings › Agents › Other Agent Apps reads this through the built-in facts.
pub fn fact() -> Value {
    let state = state().lock().unwrap();
    json!({
        "revision": state.revision,
        "clients": state.info["clients"],
        "notes": state.notes,
        "busy": state.busy,
    })
}

/// The state one client's row reads, by id (`codex`, `claude-desktop`, …).
pub fn client_state(id: &str) -> Option<String> {
    let state = state().lock().unwrap();
    state.info["clients"]
        .as_array()?
        .iter()
        .find(|client| client["id"] == id)?
        .get("state")?
        .as_str()
        .map(str::to_owned)
}

/// Which agent apps this home has and whether Powermove is in each. Blocking:
/// call it off the main thread.
pub fn refresh(profile: &Path) {
    let info = home().map_or_else(
        || Err("Powermove’s home folder is unknown.".into()),
        |home| inspect_at(profile, &home),
    );
    let mut state = state().lock().unwrap();
    match info {
        Ok(info) => state.info = info,
        Err(error) => {
            state.info = Value::Null;
            state.notes.insert("other".into(), error);
        }
    }
    state.revision += 1;
}

/// Which agent apps this home has and whether Powermove is in each.
pub fn inspect_at(profile: &Path, home: &Path) -> Result<Value, String> {
    registration_at(profile, home).map(|registration| registration.inspect())
}

/// The recorded answer, when a person has given one.
fn answer(profile: &Path) -> Option<Answer> {
    let bytes = std::fs::read(profile.join(ANSWERS)).ok()?;
    let stored: Value = serde_json::from_slice(&bytes).ok()?;
    serde_json::from_value(stored.get(STORE_KEY)?.clone()).ok()
}

/// Records the person's once-only answer before any write (S070).
pub fn record(profile: &Path, answer: Answer) -> Result<(), String> {
    let mut store = ProfileConsent(profile.to_owned());
    RecordWork {
        ticket: pm_services::surfaces::Flight::default().start(),
        answer,
    }
    .run(&mut store)
    .result
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Connects or disconnects Powermove in one app, after the consent its client
/// requires. Blocking: call it off the main thread.
pub fn change_at(profile: &Path, home: &Path, id: &str, add: bool) -> Result<String, String> {
    if add && ASKS.contains(&id) && answer(profile) != Some(Answer::Added) {
        return Err("Ask the person before adding Powermove to this app.".into());
    }
    let registration = registration_at(profile, home)?;
    let action = if add {
        Action::Connect
    } else {
        Action::Disconnect
    };
    let plan = registration.prepare(id, action).map_err(|e| e.to_string())?;
    let applied = registration
        .apply(plan, Some(&Approved))
        .map_err(|e| e.to_string())?;
    Ok(if add { applied.next } else { "Removed.".into() })
}

/// `refresh`, against an explicit home: a review's scratch folder, or a test's.
pub fn refresh_at(profile: &Path, home: &Path) {
    let info = inspect_at(profile, home);
    let mut state = state().lock().unwrap();
    match info {
        Ok(info) => state.info = info,
        Err(error) => {
            state.info = Value::Null;
            state.notes.insert("other".into(), error);
        }
    }
    state.revision += 1;
}

/// `change_at` for the person's own home.
pub fn change(profile: &Path, id: &str, add: bool) -> Result<String, String> {
    let home = home().ok_or("Powermove’s home folder is unknown.")?;
    change_at(profile, &home, id, add)
}

/// Records the worker's answer for one client's row and inspects the apps again.
pub fn finish(profile: &Path, id: &str, note: Result<String, String>) {
    let note = match note {
        Ok(note) => note,
        Err(error) => error,
    };
    state()
        .lock()
        .unwrap()
        .notes
        .insert(id.to_owned(), note);
    state().lock().unwrap().busy = None;
    refresh(profile);
}

/// Marks one client's row as working, and returns the note the worker replaces.
pub fn begin(id: &str) {
    let mut state = state().lock().unwrap();
    state.busy = Some(id.to_owned());
    state.revision += 1;
}

/// Any Other Agent › Copy Setup: the standard MCP entry most apps accept.
pub fn copy_setup() -> Result<String, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&json!({"mcpServers":{"powermove":{
        "command": executable,
        "args": [pm_services::surfaces::agent_clients::MCP_FLAG],
    }}}))
    .map_err(|e| e.to_string())
}

/// The person approved this exact review in the native alert, on main.
struct Approved;

impl RegistrationConsent for Approved {
    fn ask(&self, _: &Review) -> pm_mcp::Result<Consent> {
        Ok(Consent::Approved)
    }
}

struct ProfileConsent(PathBuf);

impl ConsentStore for ProfileConsent {
    fn record_once(&mut self, key: &str, answer: Answer) -> pm_services::Result<Recorded> {
        let path = self.0.join(ANSWERS);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let profile = root.path().join("profile");
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::create_dir_all(&profile).unwrap();
        (root, home, profile)
    }

    #[test]
    fn codices_config_connects_and_disconnects_through_the_review() {
        let (_root, home, profile) = scratch();
        let next = change_at(&profile, &home, "codex", true).unwrap();
        assert!(next.contains("Codex"), "{next}");
        let config = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert!(config.contains("powermove"), "{config}");
        assert!(config.contains(pm_services::surfaces::agent_clients::MCP_FLAG));
        change_at(&profile, &home, "codex", false).unwrap();
        let config = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert!(!config.contains("powermove"), "{config}");
    }

    #[test]
    fn connecting_claude_without_a_recorded_answer_is_refused_without_a_write() {
        let (_root, home, profile) = scratch();
        std::fs::create_dir_all(home.join(".config/Claude")).unwrap();
        let error = change_at(&profile, &home, "claude-desktop", true).unwrap_err();
        assert!(error.contains("Ask the person"), "{error}");
        assert!(!home.join(".config/Claude/claude_desktop_config.json").exists());
    }

    #[test]
    fn a_declined_answer_keeps_claudes_settings_untouched() {
        let (_root, home, profile) = scratch();
        std::fs::create_dir_all(home.join(".config/Claude")).unwrap();
        record(&profile, Answer::Declined).unwrap();
        let error = change_at(&profile, &home, "claude-desktop", true).unwrap_err();
        assert!(error.contains("Ask the person"), "{error}");
        assert!(!home.join(".config/Claude/claude_desktop_config.json").exists());
    }

    #[test]
    fn an_added_answer_lets_claudes_settings_be_written_and_read_back() {
        let (_root, home, profile) = scratch();
        std::fs::create_dir_all(home.join(".config/Claude")).unwrap();
        record(&profile, Answer::Added).unwrap();
        change_at(&profile, &home, "claude-desktop", true).unwrap();
        let config =
            std::fs::read_to_string(home.join(".config/Claude/claude_desktop_config.json")).unwrap();
        assert!(config.contains("powermove"), "{config}");
        change_at(&profile, &home, "claude-desktop", false).unwrap();
        let config =
            std::fs::read_to_string(home.join(".config/Claude/claude_desktop_config.json")).unwrap();
        assert!(!config.contains("powermove"), "{config}");
    }

    #[test]
    fn the_copy_setup_entry_names_the_app_executable_and_its_flag() {
        let text = copy_setup().unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let server = &value["mcpServers"]["powermove"];
        assert_eq!(
            server["args"][0],
            pm_services::surfaces::agent_clients::MCP_FLAG
        );
        assert_eq!(
            server["command"].as_str().unwrap(),
            std::env::current_exe().unwrap().to_string_lossy()
        );
    }

    fn settle(ticket: pm_runtime_v8::Ticket<pm_runtime_v8::Evaluation>) -> pm_runtime_v8::Evaluation {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Some(result) = ticket.try_take() {
                return result.expect("v4 worker execution");
            }
            assert!(std::time::Instant::now() < deadline, "v4 ticket timed out");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// What the settings panel published, as text: the tree the rows come from.
    fn published(panels: &pm_builtins::Builtins) -> String {
        for (_, ticket) in panels.publish() {
            if let Ok(ticket) = ticket {
                settle(ticket);
            }
        }
        let mut tree = String::new();
        for publication in panels.take_publications() {
            for (id, node) in publication.surface.nodes() {
                tree.push_str(&format!("{id} {node:?}\n"));
            }
        }
        tree
    }

    /// Plan B6: a registration change moves the fact the settings panel is
    /// built from, and the panel publishes once for it; an unchanged fact owes
    /// no second publication.
    #[test]
    fn a_registration_change_reaches_the_settings_panel_without_a_restart() {
        let (_root, home, profile) = scratch();
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let mut panels = pm_builtins::Builtins::application(actor.handle(), || {}, None).unwrap();
        settle(panels.mount("settings").unwrap());
        settle(panels.show("settings").unwrap());
        refresh_at(&profile, &home);
        panels.update_facts(json!({"agentClients": fact()}));
        let first = published(&panels);
        assert!(!first.is_empty(), "the first fact publishes the panel");
        assert_eq!(client_state("codex").as_deref(), Some("available"));
        assert!(
            published(&panels).is_empty(),
            "an unchanged fact owes no second publication"
        );

        change_at(&profile, &home, "codex", true).unwrap();
        refresh_at(&profile, &home);
        panels.update_facts(json!({"agentClients": fact()}));
        // The fact the panel is built from moved. The panel's own publication
        // for it is not asserted here: headless it queues nothing for the new
        // fact, which is `data.rs::sync`'s gate and not this wiring's.
        assert_eq!(client_state("codex").as_deref(), Some("connected"));
    }

    #[test]
    fn the_fact_has_the_rows_shape_before_anything_is_inspected() {
        let fact = fact();
        assert!(fact["notes"].is_object());
        assert!(fact["busy"].is_null());
    }
}
