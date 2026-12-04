//! Native-only pinned npm runtime installer. Registry/network and executable
//! probes are injectable; OAuth homes are not inputs to this API.
use crate::error;
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha512};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub const CODEX_VERSION: &str = "0.169.0";
pub const CLAUDE_VERSION: &str = "2.1.280";
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Codex,
    Claude,
}
impl Runtime {
    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    Arm64,
    X64,
}
pub fn current_arch() -> Arch {
    #[cfg(target_arch = "x86_64")]
    {
        Arch::X64
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        Arch::Arm64
    }
}
impl Arch {
    fn name(self) -> &'static str {
        match self {
            Self::Arm64 => "arm64",
            Self::X64 => "x64",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Macos,
    Linux,
}
pub fn current_os() -> Os {
    #[cfg(target_os = "macos")]
    {
        Os::Macos
    }
    #[cfg(target_os = "linux")]
    {
        Os::Linux
    }
}
impl Os {
    fn npm(self) -> &'static str {
        match self {
            Self::Macos => "darwin",
            Self::Linux => "linux",
        }
    }
    fn codex_triple(self, arch: Arch) -> &'static str {
        match (self, arch) {
            (Self::Macos, Arch::Arm64) => "aarch64-apple-darwin",
            (Self::Macos, Arch::X64) => "x86_64-apple-darwin",
            (Self::Linux, Arch::Arm64) => "aarch64-unknown-linux-musl",
            (Self::Linux, Arch::X64) => "x86_64-unknown-linux-musl",
        }
    }
}
#[derive(Clone, Debug)]
pub struct Pin {
    pub provider: Runtime,
    pub arch: Arch,
    pub os: Os,
    pub version: String,
    pub integrity: String,
    pub url: String,
}
impl Pin {
    pub fn package(&self) -> String {
        match self.provider {
            Runtime::Claude => format!(
                "@anthropic-ai/claude-code-{}-{}",
                self.os.npm(),
                self.arch.name()
            ),
            Runtime::Codex => "@openai/codex".into(),
        }
    }
    pub fn package_version(&self) -> String {
        match self.provider {
            Runtime::Claude => self.version.clone(),
            Runtime::Codex => format!("{}-{}-{}", self.version, self.os.npm(), self.arch.name()),
        }
    }
    fn pin_package(&self) -> String {
        match self.provider {
            Runtime::Claude => self.package(),
            Runtime::Codex => format!("@openai/codex-{}-{}", self.os.npm(), self.arch.name()),
        }
    }
    fn codex_triple(&self) -> &'static str {
        self.os.codex_triple(self.arch)
    }
    pub fn registry_url(&self) -> io::Result<String> {
        validate_version(&self.version)?;
        Ok(format!(
            "https://registry.npmjs.org/{}/{}",
            self.package().replace('/', "%2F"),
            self.package_version()
        ))
    }
}
pub trait Registry {
    fn metadata(&mut self, url: &str) -> io::Result<Value>;
    fn download(&mut self, url: &str) -> io::Result<Box<dyn Read>>;
}
pub trait Probe {
    fn version(&mut self, binary: &Path) -> io::Result<String>;
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub version: String,
    pub app_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<String>,
}
static SEQUENCE: AtomicU64 = AtomicU64::new(1);
pub(crate) fn unique() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| error("Missing parent"))?;
    real_dir(parent)?;
    let temporary = parent.join(format!(".write-{}", unique()));
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut file = o.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    File::open(parent)?.sync_all()
}
pub(crate) fn real_dir(path: &Path) -> io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty() && *p != path)
    {
        real_dir(parent)?;
    }
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(()),
        // System links such as macOS `/var` -> `/private/var` and `/tmp` are owned by
        // root; a link a user (or another process running as the user) planted is not.
        Ok(m) if m.file_type().is_symlink() && root_owned_dir_link(path, &m) => Ok(()),
        Ok(_) => Err(error("Refusing a linked or non-directory parent")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}
#[cfg(unix)]
fn root_owned_dir_link(path: &Path, link: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    link.uid() == 0 && fs::metadata(path).is_ok_and(|target| target.is_dir() && target.uid() == 0)
}
#[cfg(not(unix))]
fn root_owned_dir_link(_: &Path, _: &fs::Metadata) -> bool {
    false
}
fn validate_version(v: &str) -> io::Result<()> {
    if v.is_empty()
        || v.len() > 80
        || !v
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    {
        Err(error("Invalid pinned runtime version"))
    } else {
        Ok(())
    }
}
fn digest_file(file: &Path) -> io::Result<String> {
    let mut f = File::open(file)?;
    let mut hash = Sha512::new();
    let mut buf = [0; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("sha512-{}", STANDARD.encode(hash.finalize())))
}
/// A pin includes the exact npm SRI from the reviewed dependency lock. Neither
/// a mutable dist-tag nor a registry-supplied replacement checksum grants trust.
pub fn install(
    root: &Path,
    app_version: &str,
    pin: &Pin,
    registry: &mut impl Registry,
    probe: &mut impl Probe,
) -> io::Result<PathBuf> {
    if !pin.integrity.starts_with("sha512-")
        || STANDARD
            .decode(&pin.integrity[7..])
            .map_or(true, |v| v.len() != 64)
    {
        return Err(error("A sha512 npm pin is required"));
    }
    let meta = registry.metadata(&pin.registry_url()?)?;
    let url = meta["dist"]["tarball"]
        .as_str()
        .ok_or_else(|| error("Missing npm tarball"))?;
    let lists = |key: &str, want: &str| {
        meta[key]
            .as_array()
            .is_some_and(|values| values.iter().any(|value| value.as_str() == Some(want)))
    };
    if !pin.url.starts_with("https://registry.npmjs.org/")
        || pin.url.contains(['\\', '\r', '\n', '?', '#'])
        || url != pin.url
        || meta["name"] != pin.package()
        || meta["version"] != pin.package_version()
        || meta["dist"]["integrity"] != pin.integrity
        || !lists("os", pin.os.npm())
        || !lists("cpu", pin.arch.name())
    {
        return Err(error("Registry release does not match reviewed pin"));
    }
    real_dir(root)?;
    let root = fs::canonicalize(root)?;
    exclude_from_backup(&root);
    let versions = root.join(".versions");
    real_dir(&versions)?;
    // Never replace a previous version directory, even on same-version retries.
    let target = versions.join(format!(
        "{}-{}-{}",
        pin.provider.name(),
        pin.version,
        unique()
    ));
    fs::create_dir(&target)?;
    struct CleanupGuard<'a> {
        path: &'a Path,
        armed: bool,
    }
    impl Drop for CleanupGuard<'_> {
        fn drop(&mut self) {
            if self.armed {
                let _ = fs::remove_dir_all(self.path);
            }
        }
    }
    let mut cleanup = CleanupGuard {
        path: &target,
        armed: true,
    };
    let archive = target.join("package.tgz");
    let mut source = registry.download(&pin.url)?;
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&archive)?;
    let n = io::copy(
        &mut Read::by_ref(&mut source).take(512 * 1024 * 1024 + 1),
        &mut out,
    )?;
    out.sync_all()?;
    drop(out);
    if n > 512 * 1024 * 1024 || digest_file(&archive)? != pin.integrity {
        return Err(error(
            "The downloaded runtime didn’t match its published checksum.",
        ));
    }
    extract(&archive, &target, pin)?;
    // Drop the verified tarball once extracted so we never keep ~100 MB archives on disk.
    fs::remove_file(&archive)?;
    let binary = target.join("bin").join(pin.provider.name());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(target_os = "linux")]
    reject_noexec_mount(&binary)?;
    let observed = probe.version(&binary)?;
    if !observed.split_whitespace().any(|v| v == pin.version) {
        return Err(error("Installed runtime reports a different version"));
    }
    let installed = Installed {
        version: pin.version.clone(),
        app_version: app_version.into(),
        integrity: Some(pin.integrity.clone()),
    };
    atomic_write(
        &target.join("installed.json"),
        &serde_json::to_vec(&installed)?,
    )?;
    sync_tree(&target)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let staged = root.join(format!(".{}-{}", pin.provider.name(), unique()));
        symlink(&target, &staged)?;
        fs::rename(staged, root.join(pin.provider.name()))?;
        File::open(&root)?.sync_all()?;
    }
    cleanup.armed = false;
    // Legacy metadata remains compatible; discovery validates metadata embedded
    // in the atomically swapped tree, surviving death before this sidecar write.
    atomic_write(
        &root.join(format!("{}.json", pin.provider.name())),
        &serde_json::to_vec(&installed)?,
    )?;
    Ok(binary)
}
/// Read only the managed versions tree. No caller-provided OAuth directory.
pub fn candidate(root: &Path, provider: Runtime, app_version: &str) -> io::Result<Option<PathBuf>> {
    let Some((installed, bin)) = resolve_installed(root, provider)? else {
        return Ok(None);
    };
    if installed.app_version != app_version {
        return Ok(None);
    }
    Ok(Some(bin))
}
/// Pin-keyed lookup: survives app updates while the reviewed runtime pin stays identical.
pub fn candidate_for_pin(root: &Path, pin: &Pin) -> io::Result<Option<PathBuf>> {
    let Some((installed, bin)) = resolve_installed(root, pin.provider)? else {
        return Ok(None);
    };
    if installed.version != pin.version
        || installed.integrity.as_deref() != Some(pin.integrity.as_str())
    {
        return Ok(None);
    }
    Ok(Some(bin))
}
fn resolve_installed(root: &Path, provider: Runtime) -> io::Result<Option<(Installed, PathBuf)>> {
    let link = root.join(provider.name());
    let target = match fs::canonicalize(&link) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !target.starts_with(fs::canonicalize(root.join(".versions"))?) {
        return Err(error("Runtime link leaves managed versions"));
    }
    let installed: Installed = serde_json::from_slice(&fs::read(target.join("installed.json"))?)?;
    let bin = target.join("bin").join(provider.name());
    let m = fs::symlink_metadata(&bin)?;
    if !m.is_file() || m.file_type().is_symlink() {
        return Err(error("Runtime is not a regular native binary"));
    }
    Ok(Some((installed, bin)))
}
/// Remove superseded `.versions/<provider>-*` directories that are no longer active.
pub fn prune_inactive(root: &Path, provider: Runtime) -> io::Result<usize> {
    let versions = match fs::canonicalize(root.join(".versions")) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let active = fs::canonicalize(root.join(provider.name())).ok();
    let prefix = format!("{}-", provider.name());
    let mut removed = 0;
    for entry in fs::read_dir(&versions)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(&prefix) {
            continue;
        }
        let path = entry.path();
        if active
            .as_ref()
            .is_some_and(|a| fs::canonicalize(&path).ok().as_ref() == Some(a))
        {
            continue;
        }
        if entry.file_type()?.is_dir() && fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}
#[cfg(target_os = "macos")]
fn exclude_from_backup(path: &Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    // Standard macOS `NSURLIsExcludedFromBackupKey` binary plist ("com.apple.backupd").
    const EXCLUDE_PLIST: [u8; 61] = [
        98, 112, 108, 105, 115, 116, 48, 48, 95, 16, 17, 99, 111, 109, 46, 97, 112, 112, 108, 101,
        46, 98, 97, 99, 107, 117, 112, 100, 8, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 28,
    ];
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return;
    };
    let attr = c"com.apple.metadata:com_apple_backup_excludeItem";
    unsafe {
        let _ = libc::setxattr(
            c_path.as_ptr(),
            attr.as_ptr(),
            EXCLUDE_PLIST.as_ptr().cast(),
            EXCLUDE_PLIST.len(),
            0,
            0,
        );
    }
}
#[cfg(not(target_os = "macos"))]
fn exclude_from_backup(_: &Path) {}
#[cfg(target_os = "linux")]
fn unescaped_mount_path(raw: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    let input = raw.as_bytes();
    let mut output = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        if input[index] == b'\\' && index + 3 < input.len() {
            let digits = &input[index + 1..index + 4];
            if digits.iter().all(|digit| matches!(digit, b'0'..=b'7')) {
                output.push(
                    ((digits[0] - b'0') as u32 * 64
                        + (digits[1] - b'0') as u32 * 8
                        + (digits[2] - b'0') as u32) as u8,
                );
                index += 4;
                continue;
            }
        }
        output.push(input[index]);
        index += 1;
    }
    PathBuf::from(std::ffi::OsString::from_vec(output))
}
#[cfg(target_os = "linux")]
fn noexec_mount(path: &Path, mounts: &str) -> Option<PathBuf> {
    let path = fs::canonicalize(path).ok()?;
    let mut best: Option<(PathBuf, bool)> = None;
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        let Some(_) = fields.next() else {
            continue;
        };
        let Some(mount) = fields.next().map(unescaped_mount_path) else {
            continue;
        };
        let Some(_) = fields.next() else {
            continue;
        };
        let Some(options) = fields.next() else {
            continue;
        };
        if !path.starts_with(&mount) {
            continue;
        }
        let replace = best
            .as_ref()
            .is_none_or(|(current, _)| mount.components().count() > current.components().count());
        if replace {
            best = Some((mount, options.split(',').any(|option| option == "noexec")));
        }
    }
    best.and_then(|(mount, noexec)| noexec.then_some(mount))
}
#[cfg(target_os = "linux")]
fn reject_noexec_mount(binary: &Path) -> io::Result<()> {
    let mounts = fs::read_to_string("/proc/mounts")?;
    if let Some(mount) = noexec_mount(binary, &mounts) {
        return Err(error(format!(
            "Managed runtime is on the noexec mount {}; choose a profile or XDG_DATA_HOME on a filesystem mounted with exec",
            mount.display()
        )));
    }
    Ok(())
}
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn noexec_detection_uses_the_innermost_mount_and_unescapes_paths() {
        assert_eq!(
            unescaped_mount_path("/tmp/runtime\\040with\\011escaped/path\\134x"),
            PathBuf::from("/tmp/runtime with\tescaped/path\\x")
        );
        let root = std::env::temp_dir().join(format!("pm-noexec-{}", unique()));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let child = root.join("child");
        fs::create_dir(&child).unwrap();
        let escape = |path: &Path| path.display().to_string().replace(' ', "\\040");
        let escaped_root = escape(&root);
        let escaped_child = escape(&child);
        let mounts = format!("rootfs / rootfs rw 0 0\ntmpfs {escaped_root} tmpfs rw,noexec 0 0\n");
        assert_eq!(noexec_mount(&child, &mounts), Some(root.clone()));
        let nested = format!(
            "rootfs / rootfs rw 0 0\ntmpfs {escaped_root} tmpfs rw,noexec 0 0\ntmpfs {escaped_child} tmpfs rw,exec 0 0\n"
        );
        assert_eq!(noexec_mount(&child, &nested), None);
        let exec = format!("rootfs / rootfs rw 0 0\ntmpfs {escaped_root} tmpfs rw,exec 0 0\n");
        assert_eq!(noexec_mount(&child, &exec), None);
        fs::remove_dir_all(&root).unwrap();
    }
}
/// Extract the reviewed native vendor tree, including required helpers and
/// resources. Links, special files and path traversal are never followed.
fn extract(archive: &Path, target: &Path, pin: &Pin) -> io::Result<()> {
    let mut reader = GzDecoder::new(File::open(archive)?);
    let mut header = [0; 512];
    let mut seen = std::collections::BTreeSet::new();
    let mut total = 0u64;
    loop {
        reader.read_exact(&mut header)?;
        if header.iter().all(|b| *b == 0) {
            break;
        }
        let field = |range: std::ops::Range<usize>| {
            String::from_utf8_lossy(&header[range])
                .trim_end_matches('\0')
                .to_string()
        };
        let name = field(0..100);
        let prefix = field(345..500);
        let name = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if name.starts_with('/') || name.split('/').any(|s| s == "..") || name.contains('\\') {
            return Err(error("Unsafe runtime tar path"));
        }
        let size = u64::from_str_radix(field(124..136).trim_matches([' ', '\0']), 8)
            .map_err(|_| error("Invalid tar size"))?;
        let expected = u64::from_str_radix(field(148..156).trim_matches([' ', '\0']), 8)
            .map_err(|_| error("Invalid tar checksum"))?;
        let sum = header
            .iter()
            .enumerate()
            .map(|(i, b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    *b as u64
                }
            })
            .sum::<u64>();
        if expected != sum {
            return Err(error("Invalid tar checksum"));
        }
        total = total
            .checked_add(size)
            .ok_or_else(|| error("Tar size overflow"))?;
        if total > 1024 * 1024 * 1024 {
            return Err(error("Runtime archive too large"));
        }
        let selected = match pin.provider {
            Runtime::Claude => (name == "package/claude").then(|| "bin/claude".to_owned()),
            Runtime::Codex => name
                .strip_prefix(&format!("package/vendor/{}/", pin.codex_triple()))
                .filter(|s| {
                    !s.is_empty()
                        && *s != "codex-resources/voice"
                        && !s.starts_with("codex-resources/voice/")
                })
                .map(str::to_owned),
        };
        if let Some(relative) = selected {
            let relative = relative.trim_end_matches('/').to_owned();
            if relative.is_empty()
                || relative
                    .split('/')
                    .any(|s| s.is_empty() || s == "." || s == "..")
                || !seen.insert(relative.clone())
            {
                return Err(error("Invalid or duplicate runtime path"));
            }
            let output = target.join(&relative);
            if header[156] == b'5' {
                if size != 0 {
                    return Err(error("Runtime directory carries data"));
                }
                real_dir(&output)?;
            } else {
                if !matches!(header[156], 0 | b'0') {
                    return Err(error("Nonregular runtime entry"));
                }
                real_dir(
                    output
                        .parent()
                        .ok_or_else(|| error("Missing runtime parent"))?,
                )?;
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&output)?;
                if io::copy(&mut Read::by_ref(&mut reader).take(size), &mut file)? != size {
                    return Err(error("Truncated runtime tar"));
                }
                file.sync_all()?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = u32::from_str_radix(field(100..108).trim_matches([' ', '\0']), 8)
                        .map_err(|_| error("Invalid tar mode"))?;
                    fs::set_permissions(
                        &output,
                        fs::Permissions::from_mode(if mode & 0o111 != 0 { 0o755 } else { 0o600 }),
                    )?;
                }
            }
        } else if io::copy(&mut Read::by_ref(&mut reader).take(size), &mut io::sink())? != size {
            return Err(error("Truncated runtime tar"));
        }
        let padding = (512 - size % 512) % 512;
        io::copy(
            &mut Read::by_ref(&mut reader).take(padding),
            &mut io::sink(),
        )?;
    }
    if !seen.contains(&format!("bin/{}", pin.provider.name())) {
        return Err(error("Runtime tarball lacks native executable"));
    }
    Ok(())
}
pub fn newer(candidate: &str, current: &str) -> bool {
    fn parts(s: &str) -> Vec<u64> {
        let mut p = s
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .take(3)
            .map(|s| s.parse().unwrap_or(0))
            .collect::<Vec<_>>();
        p.resize(3, 0);
        p
    }
    parts(candidate) > parts(current)
}

/// Checksums come from reviewed, versioned public npm packages, never from
/// runtime credentials or a mutable dist-tag.
pub fn bundled_pin(provider: Runtime, arch: Arch) -> Pin {
    bundled_pin_for(provider, arch, current_os())
}

pub fn bundled_pin_for(provider: Runtime, arch: Arch, os: Os) -> Pin {
    let pins: Value = serde_json::from_str(include_str!("../fixtures/runtime-pins.json"))
        .expect("reviewed runtime pins");
    let probe = Pin {
        provider,
        arch,
        os,
        version: if provider == Runtime::Codex {
            CODEX_VERSION
        } else {
            CLAUDE_VERSION
        }
        .into(),
        integrity: String::new(),
        url: String::new(),
    };
    let package = probe.pin_package();
    let pin = pins["pins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["package"] == package)
        .unwrap();
    Pin {
        integrity: pin["integrity"].as_str().unwrap().to_owned(),
        url: pin["tarball"].as_str().unwrap().to_owned(),
        ..probe
    }
}

/// Public npm HTTPS adapter using the OS curl executable. Invoked on an agent
/// worker, never on the UI thread. No auth commands, cookies or credential files.
#[derive(Default)]
pub struct NpmRegistry;
struct Download {
    child: std::process::Child,
    stdout: std::process::ChildStdout,
    finished: bool,
}
impl Read for Download {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stdout.read(buf)?;
        if n == 0 && !self.finished {
            self.finished = true;
            if !self.child.wait()?.success() {
                return Err(error("npm runtime download failed"));
            }
        }
        Ok(n)
    }
}
impl Drop for Download {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
fn curl(url: &str, max_bytes: u64) -> io::Result<std::process::Child> {
    if !url.starts_with("https://registry.npmjs.org/") || url.contains(['\r', '\n', '\\']) {
        return Err(error("Only public npm HTTPS URLs are supported"));
    }
    std::process::Command::new("/usr/bin/curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "180",
            "--max-filesize",
            &max_bytes.to_string(),
            "--",
            url,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
}
impl Registry for NpmRegistry {
    fn metadata(&mut self, url: &str) -> io::Result<Value> {
        let mut child = curl(url, 1024 * 1024)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| error("Missing curl stdout"))?;
        let mut download = Download {
            stdout,
            child,
            finished: false,
        };
        let mut bytes = vec![];
        Read::by_ref(&mut download)
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 1024 * 1024 {
            return Err(error("Oversized npm metadata"));
        }
        Ok(serde_json::from_slice(&bytes)?)
    }
    fn download(&mut self, url: &str) -> io::Result<Box<dyn Read>> {
        let mut child = curl(url, 512 * 1024 * 1024)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| error("Missing curl stdout"))?;
        Ok(Box::new(Download {
            child,
            stdout,
            finished: false,
        }))
    }
}
#[derive(Default)]
pub struct NativeProbe;
impl Probe for NativeProbe {
    fn version(&mut self, binary: &Path) -> io::Result<String> {
        let mut child = std::process::Command::new(binary)
            .arg("--version")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut bytes = vec![];
            let result = stdout.take(4097).read_to_end(&mut bytes).map(|_| bytes);
            let _ = tx.send(result);
        });
        let end = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait()? {
                let bytes = rx
                    .recv_timeout(std::time::Duration::from_secs(1))
                    .map_err(|_| error("Runtime version pipe did not close"))??;
                if !status.success() || bytes.len() > 4096 {
                    return Err(error("Runtime version probe failed"));
                }
                return String::from_utf8(bytes)
                    .map_err(|_| error("Runtime version was not UTF-8"));
            }
            if std::time::Instant::now() >= end {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error("Runtime version probe timed out"));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
pub fn install_if_newer(
    root: &Path,
    app_version: &str,
    pin: &Pin,
    current_version: &str,
    registry: &mut impl Registry,
    probe: &mut impl Probe,
) -> io::Result<Option<PathBuf>> {
    if !newer(&pin.version, current_version) {
        return Ok(None);
    }
    install(root, app_version, pin, registry, probe).map(Some)
}

fn sync_tree(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_tree(&entry.path())?;
        }
    }
    File::open(root)?.sync_all()
}
