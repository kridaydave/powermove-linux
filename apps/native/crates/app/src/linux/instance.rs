//! Per-profile single-instance routing for the Linux desktop app.
use anyhow::{Context as _, Result};
use std::{
    io::{Read, Write},
    os::fd::AsRawFd,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
};

const MAX_MESSAGE: u32 = 1024 * 1024;

pub struct Primary {
    listener: UnixListener,
    socket: PathBuf,
}

impl Primary {
    pub fn receiver(&self) -> UnixListener {
        self.listener.try_clone().expect("listener clone")
    }

    #[cfg(test)]
    pub fn socket(&self) -> &Path {
        &self.socket
    }
}

impl Drop for Primary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

pub enum Claim {
    Primary(Primary),
    Secondary,
}

pub fn claim_or_forward(profile: &Path, path: Option<&Path>) -> Result<Claim> {
    claim_or_forward_at(profile, path, socket_path(profile))
}

fn claim_or_forward_at(_profile: &Path, path: Option<&Path>, socket: PathBuf) -> Result<Claim> {
    match send_open(&socket, path) {
        Ok(()) => return Ok(Claim::Secondary),
        Err(error) if connect_refused_or_missing(&error) => {
            let _ = std::fs::remove_file(&socket);
        }
        Err(error) => {
            return Err(error).context("Could not contact the running Powermove instance");
        }
    }
    let listener = listen(&socket)?;
    Ok(Claim::Primary(Primary { listener, socket }))
}

pub fn send_open(socket: &Path, path: Option<&Path>) -> Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    let body = serde_json::to_vec(&path.map(|path| path.to_string_lossy().into_owned()))?;
    ensure_len(body.len())?;
    stream.write_all(&(body.len() as u32).to_le_bytes())?;
    stream.write_all(&body)?;
    stream.flush()?;
    Ok(())
}

pub fn receive(stream: &mut UnixStream) -> Result<Option<PathBuf>> {
    anyhow::ensure!(
        peer_is_current_user(stream)?,
        "instance peer is another user"
    );
    let mut length = [0u8; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length);
    anyhow::ensure!(length <= MAX_MESSAGE, "instance message is too large");
    let mut body = vec![0; length as usize];
    stream.read_exact(&mut body)?;
    let path: Option<String> = serde_json::from_slice(&body)?;
    Ok(path.map(PathBuf::from))
}

pub fn listen(socket: &Path) -> Result<UnixListener> {
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(socket).context("Could not create the instance socket")?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn connect_refused_or_missing(error: &anyhow::Error) -> bool {
    error.chain().any(|error| {
        error.downcast_ref::<std::io::Error>().is_some_and(|error| {
            matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
            )
        })
    })
}

fn peer_is_current_user(stream: &UnixStream) -> Result<bool> {
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut length,
        )
    };
    anyhow::ensure!(result == 0, "could not inspect instance peer credentials");
    Ok(credentials.uid == unsafe { libc::geteuid() })
}

fn ensure_len(length: usize) -> Result<()> {
    anyhow::ensure!(
        length <= MAX_MESSAGE as usize,
        "instance message is too large"
    );
    Ok(())
}

fn socket_path(profile: &Path) -> PathBuf {
    socket_path_with_runtime(
        profile,
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
    )
}

fn socket_path_with_runtime(profile: &Path, runtime: Option<PathBuf>) -> PathBuf {
    let mut key = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    key.push(profile);
    if let Ok(canonical) = key.canonicalize() {
        key = canonical;
    }
    let mut hash = 0xcbf29ce484222325u64;
    for byte in key.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let name = format!("powermove-{hash:x}.sock");
    if let Some(runtime) = runtime.filter(|runtime| runtime.is_absolute()) {
        return runtime.join("powermove").join(name);
    }
    profile.join("instance.sock")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn tempdir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "pm-a8-instance-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn secondary_forwards_open_and_exits_successfully() {
        let profile = tempdir("forward");
        let socket = socket_path_with_runtime(&profile, None);
        let listener = listen(&socket).unwrap();
        let payload = profile.join("b.pmv");
        let client = {
            let socket = socket.clone();
            let payload = payload.clone();
            std::thread::spawn(move || send_open(&socket, Some(&payload)).unwrap())
        };
        let (mut stream, _) = listener.accept().unwrap();
        client.join().unwrap();
        assert_eq!(receive(&mut stream).unwrap(), Some(payload));
    }

    #[test]
    fn stale_socket_is_replaced_by_primary() {
        let profile = tempdir("stale");
        let socket = socket_path_with_runtime(&profile, None);
        std::fs::write(&socket, b"stale").unwrap();
        let primary = match claim_or_forward_at(&profile, None, socket.clone()).unwrap() {
            Claim::Primary(primary) => primary,
            Claim::Secondary => panic!("a stale socket must not claim the profile"),
        };
        assert!(primary.socket().exists());
        assert_eq!(
            std::fs::metadata(primary.socket())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn malformed_message_is_rejected_without_blocking_protocol_tests() {
        let pair = tempdir("protocol");
        let socket = socket_path_with_runtime(&pair, None);
        let listener = listen(&socket).unwrap();
        let writer_socket = socket.clone();
        let writer = std::thread::spawn(move || {
            let mut stream = UnixStream::connect(writer_socket).unwrap();
            stream.write_all(&(MAX_MESSAGE + 1).to_le_bytes()).unwrap();
        });
        listener.set_nonblocking(false).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        writer.join().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let started = Instant::now();
        assert!(receive(&mut stream).is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
