//! Linux `--powermove-mcp` process mode and its adaptive headless host.
use anyhow::{Context as _, Result, bail, ensure};
use pm_mcp::{
    Automation, McpSession,
    transport::{self, HandoffHandler, LoopbackServer, ToolConnection},
};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

/// The launch arguments an agent provider receives. This mode is intentionally
/// separate from editor launch arguments so MCP never starts the Linux GUI or
/// requires a display.
pub(crate) struct Launch {
    pub profile: PathBuf,
    pub agent_run: Option<String>,
}

pub(crate) fn parse(args: &[std::ffi::OsString]) -> Result<Option<Launch>> {
    if !args.iter().any(|arg| arg == "--powermove-mcp") {
        return Ok(None);
    }
    let mut profile = None;
    let mut agent_run = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--powermove-mcp" {
            continue;
        }
        if arg == "--profile" {
            ensure!(profile.is_none(), "--profile was supplied twice");
            profile = Some(PathBuf::from(
                args.next().context("--profile needs a directory")?,
            ));
        } else if arg == "--agent-run" {
            ensure!(agent_run.is_none(), "--agent-run was supplied twice");
            agent_run = Some(
                args.next()
                    .context("--agent-run needs a token")?
                    .to_str()
                    .context("--agent-run must be UTF-8")?
                    .to_owned(),
            );
        } else {
            bail!("--powermove-mcp accepts only --profile and --agent-run");
        }
    }
    let profile = super::project::resolve(profile)?;
    ensure!(
        profile.is_absolute(),
        "--powermove-mcp needs an absolute profile directory"
    );
    Ok(Some(Launch { profile, agent_run }))
}

pub(crate) fn run(launch: Launch) -> Result<()> {
    if transport::has_running_host(&launch.profile)? {
        return transport::proxy_stdio(&launch.profile, launch.agent_run).map_err(Into::into);
    }
    let session = AdaptiveSession::new(launch.profile, launch.agent_run);
    transport::serve_stdio(std::io::stdin().lock(), std::io::stdout().lock(), session)
        .map_err(Into::into)
}

enum Mode {
    Idle,
    Headless(Headless),
    Proxy(transport::Bridge),
    HandedOff,
}

struct Headless {
    automation: Arc<Mutex<Automation>>,
    connection: McpSession,
}
impl Headless {
    fn shutdown(mut self) -> pm_mcp::Result<()> {
        let mut result = self.connection.disconnect();
        let closed = self
            .automation
            .lock()
            .map_err(|_| pm_mcp::Error::invalid("MCP automation lock poisoned"))?
            .close_headless();
        if result.is_ok() {
            result = closed;
        }
        result
    }
}

struct AdaptiveSession {
    profile: PathBuf,
    agent_run: Option<String>,
    mode: Arc<Mutex<Mode>>,
    owned_servers: Vec<LoopbackServer>,
}

impl AdaptiveSession {
    fn new(profile: PathBuf, agent_run: Option<String>) -> Self {
        Self {
            profile,
            agent_run,
            mode: Arc::new(Mutex::new(Mode::Idle)),
            owned_servers: Vec::new(),
        }
    }

    fn start_headless(&self) -> anyhow::Result<(Headless, LoopbackServer)> {
        let automation = Arc::new(Mutex::new(Automation::new(
            self.profile.clone(),
            self.profile.join("exports"),
        )?));
        let handoff = HeadlessHandoff {
            automation: automation.clone(),
            mode: self.mode.clone(),
        };
        let factory = {
            let automation = automation.clone();
            move || McpSession::new(automation.clone())
        };
        let server = match LoopbackServer::start_headless_with(&self.profile, factory, handoff) {
            Ok(server) => server,
            Err(error) => {
                if let Ok(mut automation) = automation.lock() {
                    let _ = automation.close_headless();
                }
                return Err(error.into());
            }
        };
        let mut connection = McpSession::new(automation.clone());
        if let Some(run) = self.agent_run.as_deref() {
            connection.bind_agent_run(run);
        }
        Ok((
            Headless {
                automation,
                connection,
            },
            server,
        ))
    }

    fn ensure_attached(&mut self, mode: &mut Mode) -> pm_mcp::Result<()> {
        match mode {
            Mode::Headless(_) => return Ok(()),
            Mode::Proxy(bridge) => {
                if bridge.is_connected() || transport::has_running_host(&self.profile)? {
                    return Ok(());
                }
                *mode = Mode::Idle;
            }
            Mode::HandedOff => {
                if wait_for_running_host(&self.profile, Duration::from_secs(3))? {
                    *mode = Mode::Proxy(transport::Bridge::open(
                        &self.profile,
                        self.agent_run.clone(),
                    )?);
                    return Ok(());
                }
                *mode = Mode::Idle;
            }
            Mode::Idle => {}
        }
        if transport::has_running_host(&self.profile)? {
            *mode = Mode::Proxy(transport::Bridge::open(
                &self.profile,
                self.agent_run.clone(),
            )?);
            return Ok(());
        }
        match self.start_headless() {
            Ok((headless, server)) => {
                self.owned_servers.push(server);
                *mode = Mode::Headless(headless);
                Ok(())
            }
            Err(error) => {
                if wait_for_running_host(&self.profile, Duration::from_secs(1))? {
                    *mode = Mode::Proxy(transport::Bridge::open(
                        &self.profile,
                        self.agent_run.clone(),
                    )?);
                    return Ok(());
                }
                Err(pm_mcp::Error::unavailable(error.to_string()))
            }
        }
    }
}

impl ToolConnection for AdaptiveSession {
    fn bind_agent_run(&mut self, token: &str) {
        self.agent_run = Some(token.to_owned());
        if let Mode::Headless(headless) = &mut *self.mode.lock().unwrap() {
            headless.connection.bind_agent_run(token);
        }
    }

    fn list(&mut self) -> pm_mcp::Result<Value> {
        let mut mode = self.mode.lock().unwrap();
        match &mut *mode {
            Mode::Idle | Mode::HandedOff => Ok(serde_json::json!(pm_mcp::catalog::served_tools())),
            Mode::Proxy(bridge) => bridge.list(),
            Mode::Headless(headless) => headless.connection.list(),
        }
    }

    fn invoke(&mut self, name: &str, args: Value) -> pm_mcp::Result<Value> {
        let mode_arc = self.mode.clone();
        let mut mode = mode_arc.lock().unwrap();
        self.ensure_attached(&mut mode)?;
        match &mut *mode {
            Mode::Proxy(bridge) => bridge.invoke(name, args),
            Mode::Headless(headless) => headless.connection.invoke(name, args),
            Mode::Idle | Mode::HandedOff => {
                Err(pm_mcp::Error::unavailable("MCP host failed to attach"))
            }
        }
    }

    fn disconnect(&mut self) -> pm_mcp::Result<()> {
        for mut server in self.owned_servers.drain(..) {
            server.shutdown();
        }
        let current = {
            let mut mode = self.mode.lock().unwrap();
            std::mem::replace(&mut *mode, Mode::Idle)
        };
        match current {
            Mode::Idle | Mode::HandedOff => Ok(()),
            Mode::Proxy(mut bridge) => bridge.disconnect(),
            Mode::Headless(headless) => headless.shutdown(),
        }
    }
}

impl Drop for AdaptiveSession {
    fn drop(&mut self) {
        let _ = self.disconnect();
    }
}

struct HeadlessHandoff {
    automation: Arc<Mutex<Automation>>,
    mode: Arc<Mutex<Mode>>,
}

impl HandoffHandler for HeadlessHandoff {
    fn check(&self) -> pm_mcp::Result<()> {
        let automation = self
            .automation
            .lock()
            .map_err(|_| pm_mcp::Error::invalid("MCP automation lock poisoned"))?;
        if automation.export_jobs.has_running() {
            return Err(pm_mcp::Error::conflict(
                "The MCP host has running export jobs",
            ));
        }
        Ok(())
    }

    fn release(&self) -> pm_mcp::Result<()> {
        let mut mode = self.mode.lock().unwrap();
        match std::mem::replace(&mut *mode, Mode::HandedOff) {
            Mode::Headless(headless) => headless.shutdown(),
            other => {
                *mode = other;
                Ok(())
            }
        }
    }
}

fn wait_for_running_host(profile: &std::path::Path, timeout: Duration) -> pm_mcp::Result<bool> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if transport::has_running_host(profile)? {
            return Ok(true);
        }
        if std::time::Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}
