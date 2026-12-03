//! Agent-provider environment on Linux.
//!
//! Powermove-managed provider keys use the desktop Secret Service. Provider
//! runtimes keep their own isolated homes under the throwaway or default
//! profile (`pm_agents::launch::Environment`); in particular Codex owns its
//! `codex-runtime/auth.json` store, as it does in the macOS build.
use pm_agents::edge::{KeychainMode, Net, ReqwestNet, Reroute, SecretService, keychain_mode};
use std::path::PathBuf;
use std::sync::Arc;

/// The environment the Agent panel and Settings › Accounts use on Linux.
///
/// The provider-keys door follows the same development switch as macOS. With
/// it off no Secret Service item is read merely to present account status;
/// ChatGPT/Claude's own runtime sign-in remains available either way.
pub fn environment(
    profile: PathBuf,
) -> (
    pm_agents::launch::Environment,
    Arc<pm_agents::account::Opener>,
) {
    let mut environment = pm_agents::launch::Environment::current(
        profile.clone(),
        pm_mcp::catalog::names(),
        pm_mcp::catalog::composition_names(),
    );
    environment.keychain_prefix = "com.powermove.native".into();
    let net: Arc<dyn Net> = Arc::new(ReqwestNet);
    environment.net = Some(Reroute::from_env(&environment.vars, net));
    let switch = cfg!(feature = "aero-trial")
        || (cfg!(debug_assertions)
            && (environment.vars.get("PM_AERO_DEV").is_some_and(|value| value == "1")
                || profile.join("aero-dev").is_file()));
    if switch {
        environment.secrets = match keychain_mode(&environment.vars) {
            KeychainMode::Real => Some(Arc::new(SecretService)),
            KeychainMode::Fake(store) => Some(Arc::new(store)),
            KeychainMode::Refused(why) => Some(Arc::new(pm_agents::edge::RefusedKeychain(why))),
        };
    }
    (environment, Arc::new(pm_agents::account::open_in_browser))
}
