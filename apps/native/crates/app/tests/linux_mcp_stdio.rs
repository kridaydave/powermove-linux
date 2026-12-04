#![cfg(target_os = "linux")]

use pm_kernel::{
    KernelActor, KernelConfig,
    locks::OpenDecision,
    persistence::DiskFormat,
    session::{ShellCall, ShellReply},
};
use pm_mcp::{Automation, McpSession, app_host::Host, transport::LoopbackServer};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

fn attach(actor: &KernelActor, profile: &Path) {
    let reply = actor
        .handle()
        .shell(ShellCall::AttachLibrary {
            profile: profile.to_owned(),
            format: DiskFormat::V1_3,
            electron_profile: None,
        })
        .wait()
        .expect("kernel actor answers")
        .expect("library attach is accepted");
    assert!(matches!(
        reply,
        ShellReply::Library(OpenDecision::Writable)
    ));
}

struct RunningHost {
    _root: tempfile::TempDir,
    profile: PathBuf,
    server: Option<LoopbackServer>,
    actor: Option<KernelActor>,
}

impl RunningHost {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        Self::in_root(root, profile)
    }

    fn in_root(root: tempfile::TempDir, profile: PathBuf) -> Self {
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(profile.join("journals")),
            backup_root: Some(profile.join("backups")),
            ..Default::default()
        });
        attach(&actor, &profile);
        let host = Host::new(actor.handle(), profile.clone());
        let automation = Arc::new(Mutex::new(Automation::attached(
            host,
            profile.join("exports"),
        )));
        {
            let mut automation = automation.lock().unwrap();
            automation.agent_workspace = Some(Arc::new(pm_agents::launch::grants::workspace));
            automation.agent_grants = Some(Arc::new(|token: &str| {
                pm_agents::launch::grants::resolve(token).map(|(run, access)| {
                    let access = if access == pm_agents::Access::Editor {
                        "editor"
                    } else {
                        "project"
                    };
                    (run, access.to_owned())
                })
            }));
            automation.agent_projects = Some(Arc::new(pm_agents::launch::grants::project));
        }
        let factory = {
            let automation = automation.clone();
            move || McpSession::new(automation.clone())
        };
        let server = LoopbackServer::start_with(&profile, factory).unwrap();
        Self {
            _root: root,
            profile,
            server: Some(server),
            actor: Some(actor),
        }
    }
}

impl Drop for RunningHost {
    fn drop(&mut self) {
        if let Some(mut server) = self.server.take() {
            server.shutdown();
        }
        if let Some(actor) = self.actor.take() {
            actor.shutdown();
        }
    }
}

struct StdioMcp {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<std::io::Result<String>>,
    _reader: std::thread::JoinHandle<()>,
}

impl StdioMcp {
    fn spawn(profile: &Path, token: Option<&str>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_powermove-native"));
        command
            .arg("--powermove-mcp")
            .arg("--profile")
            .arg(profile)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(token) = token {
            command.arg("--agent-run").arg(token);
        }
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            _reader: reader,
        }
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        self.stdin.flush().unwrap();
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(10))
            .expect("MCP stdio response timed out")
            .unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], id);
        response
    }

    fn close(mut self) {
        drop(self.stdin);
        let status = self.child.wait().unwrap();
        assert!(status.success(), "MCP stdio process failed: {status}");
    }
}

fn initialize(client: &mut StdioMcp) {
    let response = client.request(
        1,
        "initialize",
        json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}),
    );
    assert_eq!(response["result"]["serverInfo"]["name"], "powermove");
}

fn call_list_projects(client: &mut StdioMcp, id: u64) -> Value {
    client.request(
        id,
        "tools/call",
        json!({"name":"list_projects","arguments":{}}),
    )["result"]
        .clone()
}

#[test]
fn stdio_launch_proxies_to_the_running_host_and_enforces_grant_lifetime() {
    let host = RunningHost::new();
    let grant = pm_agents::launch::grants::issue(
        "linux-stdio-fixture",
        pm_agents::Access::Editor,
        None,
    )
    .unwrap();
    let mut client = StdioMcp::spawn(&host.profile, Some(grant.token()));
    initialize(&mut client);
    let tools = client.request(2, "tools/list", json!({}));
    assert!(
        tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "list_projects")
    );
    let live = call_list_projects(&mut client, 3);
    assert_ne!(live["isError"], true, "live grant was rejected: {live}");
    let token = grant.token().to_owned();
    drop(grant);
    let revoked = call_list_projects(&mut client, 4);
    assert_eq!(revoked["isError"], true);
    assert!(
        revoked["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("no longer active"),
        "revoked token outcome: {revoked}"
    );
    assert_eq!(pm_agents::launch::grants::resolve(&token), None);
    client.close();
}

#[test]
fn stdio_launch_rejects_a_forged_grant_token() {
    let host = RunningHost::new();
    let forged = "00".repeat(32);
    let mut client = StdioMcp::spawn(&host.profile, Some(&forged));
    initialize(&mut client);
    let rejected = call_list_projects(&mut client, 2);
    assert_eq!(rejected["isError"], true);
    assert!(
        rejected["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("no longer active"),
        "forged token outcome: {rejected}"
    );
    client.close();
}

#[test]
fn stdio_launch_starts_an_isolated_headless_host_per_profile() {
    let first_root = tempfile::tempdir().unwrap();
    let second_root = tempfile::tempdir().unwrap();
    let first_profile = first_root.path().join("profile-a");
    let second_profile = second_root.path().join("profile-b");
    let mut first = StdioMcp::spawn(&first_profile, None);
    let mut second = StdioMcp::spawn(&second_profile, None);
    initialize(&mut first);
    initialize(&mut second);
    assert_ne!(call_list_projects(&mut first, 2)["isError"], true);
    assert_ne!(call_list_projects(&mut second, 2)["isError"], true);
    let first_descriptor = first_profile.join("mcp/connection.json");
    let second_descriptor = second_profile.join("mcp/connection.json");
    assert!(first_descriptor.exists());
    assert!(second_descriptor.exists());
    let first_owner: Value = serde_json::from_slice(&std::fs::read(&first_descriptor).unwrap()).unwrap();
    let second_owner: Value =
        serde_json::from_slice(&std::fs::read(&second_descriptor).unwrap()).unwrap();
    assert_ne!(first_owner["instanceId"], second_owner["instanceId"]);
    first.close();
    second.close();
    assert!(!first_descriptor.exists());
    assert!(!second_descriptor.exists());
}

#[test]
fn gui_handoff_replaces_the_headless_owner_and_stdio_continues_as_a_proxy() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let mut client = StdioMcp::spawn(&profile, None);
    initialize(&mut client);
    assert_ne!(call_list_projects(&mut client, 2)["isError"], true);
    assert!(profile.join("mcp/connection.json").exists());

    let outcome = pm_mcp::transport::request_headless_handoff(&profile, Duration::from_secs(5))
        .unwrap();
    assert_eq!(
        outcome,
        pm_mcp::transport::HandoffOutcome::HandedOff
    );
    assert!(!profile.join("mcp/connection.json").exists());

    let host = RunningHost::in_root(root, profile.clone());
    assert!(profile.join("mcp/connection.json").exists());
    let proxied = call_list_projects(&mut client, 3);
    assert_ne!(
        proxied["isError"], true,
        "stdio did not continue after handoff: {proxied}"
    );
    client.close();
    drop(host);
}
