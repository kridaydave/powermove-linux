//! A bus with no portal is `NoPortal`, not a portal too old to use.
//!
//! `ashpd` cannot tell the two apart: reading the interface's `version` property
//! fails when there is no portal, and `Proxy::with_connection` turns that failure
//! into `Ok(1)` (`ashpd-0.13.13/src/proxy.rs:104`). That is why `support()` asks
//! the bus about `org.freedesktop.portal.Desktop` before it reads a version at
//! all, and this is the case that fails when it stops asking.
//!
//! The child runs on a bus whose configuration names **no servicedir**, so nothing
//! can be activated on it and the portal is `Missing` however the box is
//! installed. `XDG_DATA_DIRS` cannot do that job: activation on a session bus reads
//! `/usr/share/dbus-1/services` regardless of it, and on a normal desktop that
//! holds `org.freedesktop.portal.Desktop.service` — which is how an "empty bus"
//! test passes only on a box with no portal at all.

#![cfg(target_os = "linux")]

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const CHILD: &str = "PM_CAPTURE_EMPTY_BUS_CHILD";
const NAME: &str = "a_bus_with_no_portal_answers_no_portal";

/// A session bus that can own names and carry messages, with no `<servicedir>`:
/// there is nothing for it to activate.
const BUS_CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

#[test]
fn a_bus_with_no_portal_answers_no_portal() {
    if std::env::var_os(CHILD).is_some() {
        return read_answer();
    }
    let Some(bus) = find("dbus-run-session") else {
        return skipped("dbus-run-session is not on this box, so no empty bus can be made");
    };
    if pm_capture::pipewire::load().is_err() {
        return skipped(
            "libpipewire cannot be loaded here, so the probe would stop before the bus",
        );
    }

    let config = std::env::temp_dir().join("pm-capture-empty-bus.conf");
    std::fs::write(&config, BUS_CONFIG).expect("a bus configuration to write");
    let output = Command::new(bus)
        .arg(format!("--config-file={}", config.display()))
        .arg("--")
        .arg(std::env::current_exe().expect("this test binary"))
        .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .output()
        .expect("the child runs under a fresh bus");

    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the child failed: {text}");
    assert!(
        text.contains("Unsupported(NoPortal)"),
        "a bus with no portal read as: {text}"
    );
}

/// Prints the answer once the probe settles. The probe runs on a worker, so the
/// first reads are `Unknown` by design.
fn read_answer() {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let answer = pm_capture::support();
        if !matches!(answer, pm_capture::Support::Unknown) {
            println!("{answer:?}");
            return;
        }
        if Instant::now() > deadline {
            println!("still Unknown after twenty seconds");
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Says why nothing was proved, where it can be seen. libtest captures `eprintln!`
/// on a passing test, so a reason written that way leaves a green `ok` and no
/// trace of the skip; this goes straight to the descriptor.
fn skipped(reason: &str) {
    let mut line = String::from("skipped: ");
    line.push_str(reason);
    line.push('\n');
    let _ = std::io::stderr().write_all(line.as_bytes());
}

fn find(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(program))
            .find(|path| path.is_file())
    })
}
