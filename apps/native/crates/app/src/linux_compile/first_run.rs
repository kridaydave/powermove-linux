//! Portable first-run planning types compiled in the Linux closure. The
//! platform drive/presentation remains outside this non-shipping target.
pub use pm_first_launch::{Config, Launch};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub config: Option<Config>,
    pub original: Option<Config>,
    pub profile: PathBuf,
    pub launch: Launch,
    pub onboard: bool,
}

#[derive(Default)]
pub struct Flow;
