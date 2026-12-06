//! The render queue's worker owns the profile index and frozen export inputs.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, mpsc},
};

const MAX_INDEX_BYTES: usize = 64 * 1024;
const MAX_HISTORY: usize = 20;
const MAX_NAME_BYTES: usize = 160;

type Operation = Box<dyn FnOnce(&mut Queue) + Send>;
pub type Reply<T> = async_channel::Receiver<Result<T, String>>;

#[derive(Clone)]
pub struct Store(mpsc::Sender<Operation>);

impl Store {
    fn open(path: PathBuf) -> Self {
        let (send, receive) = mpsc::channel::<Operation>();
        if let Err(error) = std::thread::Builder::new()
            .name("render-queue".into())
            .spawn(move || {
                let mut queue = Queue::load(path);
                for operation in receive {
                    operation(&mut queue);
                }
            })
        {
            eprintln!("Could not start render queue worker: {error}");
        }
        Self(send)
    }

    pub fn submit<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Queue) -> Result<T, String> + Send + 'static,
    ) -> Reply<T> {
        let (send, receive) = async_channel::bounded(1);
        let _ = self.0.send(Box::new(move |queue| {
            let _ = send.try_send(operation(queue));
        }));
        receive
    }

    pub async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Queue) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        self.submit(operation)
            .recv()
            .await
            .map_err(|_| "Render queue worker stopped".to_string())?
    }
}

pub fn store(profile: &Path) -> Store {
    static STORES: OnceLock<Mutex<HashMap<PathBuf, Store>>> = OnceLock::new();
    STORES
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(profile.to_owned())
        .or_insert_with(|| Store::open(profile.join("render-queue.json")))
        .clone()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Status {
    Pending,
    Rendering,
    Interrupted,
    Done,
    Failed,
    Cancelled,
}

impl Status {
    fn has_snapshot(self) -> bool {
        matches!(self, Self::Pending | Self::Rendering | Self::Interrupted)
    }

    fn retains_pin(self) -> bool {
        matches!(
            self,
            Self::Pending | Self::Rendering | Self::Interrupted | Self::Failed
        )
    }
}

#[derive(Clone, Default)]
struct Details {
    format: String,
    profile: Option<String>,
    destination: PathBuf,
    progress: f64,
    error: String,
    cancel: bool,
}

fn lexical_absolute(path: &Path) -> PathBuf {
    let mut absolute = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
    };
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => absolute.push(prefix.as_os_str()),
            std::path::Component::RootDir => absolute.push(component.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !absolute.pop() {
                    absolute.push("..");
                }
            }
            std::path::Component::Normal(part) => absolute.push(part),
        }
    }
    absolute
}

fn input_path(input: &Value, text: &str, bytes: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    if let Some(bytes) = input[bytes].as_array() {
        use std::os::unix::ffi::OsStringExt;
        let bytes: Option<Vec<u8>> = bytes
            .iter()
            .map(|byte| byte.as_u64().and_then(|byte| u8::try_from(byte).ok()))
            .collect();
        if let Some(bytes) = bytes {
            return Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)));
        }
    }
    input[text].as_str().map(PathBuf::from)
}

impl Details {
    fn from_input(input: &Value) -> Self {
        Self {
            format: input["options"]["format"]
                .as_str()
                .unwrap_or_default()
                .into(),
            profile: input["options"]["profile"].as_str().map(str::to_owned),
            destination: input_path(input, "destination", "destinationBytes").unwrap_or_default(),
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PinDirectory {
    display: String,
    #[serde(default)]
    bytes: Vec<u8>,
}

impl PinDirectory {
    fn new(path: &Path) -> Self {
        Self {
            display: path.to_string_lossy().into_owned(),
            bytes: path.as_os_str().as_encoded_bytes().to_vec(),
        }
    }

    fn from_input(input: &Value) -> Option<Self> {
        input_path(input, "pinDirectory", "pinDirectoryBytes").map(|path| Self::new(&path))
    }

    fn path(&self) -> PathBuf {
        #[cfg(unix)]
        if !self.bytes.is_empty() {
            use std::os::unix::ffi::OsStringExt;
            return PathBuf::from(std::ffi::OsString::from_vec(self.bytes.clone()));
        }
        PathBuf::from(&self.display)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Row {
    id: u64,
    name: String,
    status: Status,
    #[serde(default, skip_serializing_if = "is_zero")]
    finished_at: u64,
    #[serde(skip)]
    details: Details,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin_directory: Option<PinDirectory>,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl Row {
    fn new(id: u64, status: Status, input: &Value) -> Self {
        let name = input["name"].as_str().unwrap_or("Untitled");
        Self {
            id,
            name: name[..name.floor_char_boundary(MAX_NAME_BYTES)].to_owned(),
            status,
            finished_at: 0,
            details: Details::from_input(input),
            pin_directory: PinDirectory::from_input(input),
        }
    }

    fn settle(&mut self, status: Status, error: String) {
        self.status = status;
        self.finished_at = now();
        self.details.error = error;
        self.details.cancel = false;
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Index {
    last_id: u64,
    rows: Vec<Row>,
}

impl Index {
    fn prune_history(&mut self) {
        let mut history: Vec<_> = self
            .rows
            .iter()
            .filter(|row| !row.status.has_snapshot())
            .map(|row| (row.finished_at, row.id))
            .collect();
        if history.len() <= MAX_HISTORY {
            return;
        }
        history.sort_unstable();
        let cutoff = history[history.len() - MAX_HISTORY];
        self.rows
            .retain(|row| row.status.has_snapshot() || (row.finished_at, row.id) >= cutoff);
    }
}

#[derive(Deserialize)]
struct LegacyRow {
    id: u64,
    status: Status,
    input: Value,
    #[serde(default)]
    finished_at: u64,
}

pub struct Queue {
    path: PathBuf,
    index: Index,
    load_error: Option<String>,
    panel_pins: HashSet<PathBuf>,
    snapshot_pins: HashSet<PathBuf>,
    pin_sweep_safe: bool,
}

impl Queue {
    fn load(path: PathBuf) -> Self {
        let mut queue = Self {
            path,
            index: Index::default(),
            load_error: None,
            panel_pins: HashSet::new(),
            snapshot_pins: HashSet::new(),
            pin_sweep_safe: true,
        };
        if let Err(error) = queue.read_index() {
            queue.load_error = Some(format!("Could not read render queue: {error}"));
        } else {
            queue.remove_orphaned_snapshots();
            queue.remove_orphaned_pin_directories();
            queue.snapshot_pins.clear();
        }
        queue
    }

    fn recover_snapshot_pins(&mut self) {
        if !Self::real_directory(&self.snapshot_dir()) {
            return;
        }
        let Ok(entries) = fs::read_dir(self.snapshot_dir()) else {
            return;
        };
        let mut by_id = HashMap::new();
        for entry in entries.flatten() {
            let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".pmv-snapshot"))
                .and_then(|id| id.parse::<u64>().ok())
            else {
                continue;
            };
            let input = fs::read(entry.path())
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            let Some(input) = input else {
                self.pin_sweep_safe = false;
                continue;
            };
            if input.get("pinDirectory").is_none() && input.get("pinDirectoryBytes").is_none() {
                continue;
            }
            let key = PinDirectory::from_input(&input).and_then(|pin| self.pin_key(&pin.path()));
            if let Some(key) = key {
                self.snapshot_pins.insert(key.clone());
                by_id.insert(id, key);
            } else {
                self.pin_sweep_safe = false;
            }
        }
        let normalized: HashMap<u64, Option<PinDirectory>> = self
            .index
            .rows
            .iter()
            .map(|row| {
                (
                    row.id,
                    row.pin_directory
                        .as_ref()
                        .and_then(|pin| self.normalized_pin(pin)),
                )
            })
            .collect();
        for row in &mut self.index.rows {
            row.pin_directory = normalized.get(&row.id).cloned().flatten();
            if row.pin_directory.is_none()
                && row.status.has_snapshot()
                && let Some(key) = by_id.get(&row.id)
            {
                row.pin_directory = Some(PinDirectory::new(key));
            }
        }
    }

    fn read_index(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.recover_snapshot_pins();
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'[') {
            let legacy: Vec<LegacyRow> = serde_json::from_slice(&bytes)?;
            for old in legacy {
                let mut row = Row::new(old.id, old.status, &old.input);
                if let Some(pin) = row.pin_directory.take() {
                    row.pin_directory = self.normalized_pin(&pin);
                }
                row.finished_at = old.finished_at;
                if row.status.has_snapshot() {
                    row.status = Status::Interrupted;
                    self.write_snapshot(row.id, &old.input)?;
                }
                self.index.last_id = self.index.last_id.max(row.id);
                self.index.rows.push(row);
            }
            self.index.prune_history();
            self.save()?;
        } else {
            self.index = serde_json::from_slice(&bytes)?;
            for row in &mut self.index.rows {
                if row.status.has_snapshot() {
                    row.status = Status::Interrupted;
                }
            }
        }
        // A panel Try Again for a failed export belongs to the process that
        // showed it. After a restart only interrupted queue rows can retry.
        for row in &mut self.index.rows {
            if row.status == Status::Failed {
                row.pin_directory = None;
            }
        }
        self.recover_snapshot_pins();
        Ok(())
    }

    fn snapshot_dir(&self) -> PathBuf {
        self.path.with_file_name("render-jobs")
    }

    fn snapshot_path(&self, id: u64) -> PathBuf {
        self.snapshot_dir().join(format!("{id}.pmv-snapshot"))
    }

    fn write_snapshot(&self, id: u64, input: &Value) -> Result<(), String> {
        write_atomic(&self.snapshot_path(id), |writer| {
            serde_json::to_writer(writer, input)?;
            Ok(())
        })
        .map_err(|error| format!("Could not save export snapshot: {error}"))
    }

    fn remove_snapshot(&self, id: u64) {
        if let Err(error) = fs::remove_file(self.snapshot_path(id))
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("Could not remove render queue snapshot: {error}");
        }
    }

    fn remove_orphaned_snapshots(&self) {
        let Ok(entries) = fs::read_dir(self.snapshot_dir()) else {
            return;
        };
        let live: HashSet<_> = self
            .index
            .rows
            .iter()
            .filter(|row| row.status.has_snapshot())
            .map(|row| row.id)
            .collect();
        for entry in entries.flatten() {
            if let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".pmv-snapshot"))
                .and_then(|id| id.parse::<u64>().ok())
                && !live.contains(&id)
            {
                self.remove_snapshot(id);
            }
        }
    }

    fn pin_key(&self, path: &Path) -> Option<PathBuf> {
        let name = path.file_name()?;
        if !name
            .to_str()
            .is_some_and(|name| name.starts_with("export-media-"))
        {
            return None;
        }
        let key = Path::new("render-jobs").join(name);
        if path == key || path == Path::new(name) {
            return Some(key);
        }
        let parent = path.parent()?;
        (lexical_absolute(parent) == lexical_absolute(&self.snapshot_dir())).then_some(key)
    }

    fn normalized_pin(&self, pin: &PinDirectory) -> Option<PinDirectory> {
        self.pin_key(&pin.path()).map(|key| PinDirectory::new(&key))
    }

    fn real_directory(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|metadata| {
            metadata.file_type().is_dir() && !metadata.file_type().is_symlink()
        })
    }

    fn live_pin_keys(&self) -> HashSet<PathBuf> {
        self.index
            .rows
            .iter()
            .filter(|row| row.status.retains_pin())
            .filter_map(|row| row.pin_directory.as_ref().map(PinDirectory::path))
            .filter_map(|path| self.pin_key(&path))
            .chain(self.panel_pins.iter().cloned())
            .chain(self.snapshot_pins.iter().cloned())
            .collect()
    }

    fn remove_pin_directory(&self, path: &Path) {
        if self.pin_key(path).is_none() || !Self::real_directory(path) {
            return;
        }
        if let Err(error) = fs::remove_dir_all(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("Could not remove pinned export media: {error}");
        }
    }

    fn remove_orphaned_pin_directories(&self) {
        if !self.pin_sweep_safe || !Self::real_directory(&self.snapshot_dir()) {
            return;
        }
        let Ok(entries) = fs::read_dir(self.snapshot_dir()) else {
            return;
        };
        let live = self.live_pin_keys();
        for entry in entries.flatten() {
            let path = entry.path();
            if entry
                .file_type()
                .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink())
                && self.pin_key(&path).is_some_and(|key| !live.contains(&key))
            {
                self.remove_pin_directory(&path);
            }
        }
    }

    fn save(&self) -> Result<(), String> {
        if let Some(error) = &self.load_error {
            return Err(error.clone());
        }
        let bytes = serde_json::to_vec(&self.index).map_err(|error| error.to_string())?;
        if bytes.len() > MAX_INDEX_BYTES {
            return Err("The render queue is full. Remove an interrupted export or render the waiting jobs first.".into());
        }
        write_atomic(&self.path, |writer| {
            writer.write_all(&bytes)?;
            Ok(())
        })
        .map_err(|error| format!("Could not save render queue: {error}"))
    }

    fn change<T>(&mut self, f: impl FnOnce(&mut Index) -> Result<T, String>) -> Result<T, String> {
        let before = self.index.clone();
        let result = f(&mut self.index).and_then(|value| {
            self.index.prune_history();
            self.save()?;
            self.remove_orphaned_pin_directories();
            Ok(value)
        });
        if result.is_err() {
            self.index = before;
        }
        result
    }

    pub fn add(&mut self, input: Value) -> Result<u64, String> {
        self.insert(input, Status::Pending)
    }

    pub fn add_rendering(&mut self, input: Value) -> Result<u64, String> {
        self.insert(input, Status::Rendering)
    }

    fn insert(&mut self, input: Value, status: Status) -> Result<u64, String> {
        if let Some(error) = &self.load_error {
            return Err(error.clone());
        }
        let id = self
            .index
            .last_id
            .checked_add(1)
            .ok_or("Render queue ran out of IDs")?;
        let mut row = Row::new(id, status, &input);
        if let Some(pin) = row.pin_directory.take() {
            row.pin_directory = self.normalized_pin(&pin);
        }
        self.write_snapshot(id, &input)?;
        let result = self.change(|index| {
            index.last_id = id;
            index.rows.push(row);
            Ok(id)
        });
        if result.is_err() {
            self.remove_snapshot(id);
            if let Some(pin) = PinDirectory::from_input(&input) {
                let path = pin.path();
                if self
                    .pin_key(&path)
                    .is_some_and(|key| !self.live_pin_keys().contains(&key))
                {
                    self.remove_pin_directory(&path);
                }
            }
        } else if status == Status::Rendering
            && let Some(pin) = PinDirectory::from_input(&input)
            && let Some(key) = self.pin_key(&pin.path())
        {
            self.panel_pins.remove(&key);
        }
        result
    }

    pub fn take_pending(&mut self) -> Result<Option<(u64, Value)>, String> {
        if self
            .index
            .rows
            .iter()
            .any(|row| row.status == Status::Rendering)
        {
            return Ok(None);
        }
        let Some(id) = self
            .index
            .rows
            .iter()
            .find(|row| row.status == Status::Pending)
            .map(|row| row.id)
        else {
            return Ok(None);
        };
        let input = File::open(self.snapshot_path(id))
            .map_err(|error| error.to_string())
            .and_then(|file| {
                serde_json::from_reader(BufReader::new(file)).map_err(|error| error.to_string())
            });
        let input = match input {
            Ok(input) => input,
            Err(error) => {
                let error = format!("Could not read export snapshot: {error}");
                self.finish(id, "Failed", error.clone())?;
                return Err(error);
            }
        };
        self.change(|index| {
            let row = find_row(&mut index.rows, id)?;
            row.details = Details::from_input(&input);
            row.status = Status::Rendering;
            Ok(Some((id, input)))
        })
    }

    pub fn finish(&mut self, id: u64, status: &str, error: String) -> Result<(), String> {
        let status = match status {
            "Done" => Status::Done,
            "Failed" => Status::Failed,
            "Cancelled" => Status::Cancelled,
            _ => return Err("Invalid export outcome".into()),
        };
        let finished_pin = {
            let row = find_row(&mut self.index.rows, id)?;
            row.settle(status, error);
            row.pin_directory.clone()
        };
        if matches!(status, Status::Done | Status::Cancelled)
            && let Some(pin) = finished_pin
        {
            // A panel retry reuses the failed row's pins. Once that retry
            // settles, the failure it answered no longer owns them.
            for row in &mut self.index.rows {
                if row.status == Status::Failed && row.pin_directory.as_ref() == Some(&pin) {
                    row.pin_directory = None;
                }
            }
        }
        self.index.prune_history();
        // The worker has already finished. Release the in-memory reservation
        // even if saving fails. Keep its snapshot until a new index is saved.
        self.save()?;
        self.remove_orphaned_snapshots();
        self.remove_orphaned_pin_directories();
        Ok(())
    }

    fn move_pending(rows: &mut [Row], id: u64, earlier: bool) -> Result<(), String> {
        let from = rows
            .iter()
            .position(|row| row.id == id && row.status == Status::Pending)
            .ok_or("Only waiting jobs can be moved")?;
        let pending = |at: &usize| rows[*at].status == Status::Pending;
        let to = if earlier {
            (0..from).rev().find(pending)
        } else {
            (from + 1..rows.len()).find(pending)
        };
        if let Some(to) = to {
            rows.swap(from, to);
        }
        Ok(())
    }

    pub fn action(&mut self, id: u64, action: &str) -> Result<(), String> {
        if action == "cancel"
            && let Ok(row) = find_row(&mut self.index.rows, id)
            && row.status == Status::Rendering
        {
            row.details.cancel = true;
            return Ok(());
        }
        self.change(|index| {
            let rows = &mut index.rows;
            match action {
                "clear" => rows.retain(|row| row.status.has_snapshot()),
                "moveUp" | "moveDown" => Self::move_pending(rows, id, action == "moveUp")?,
                _ => {
                    let row = find_row(rows, id)?;
                    match action {
                        "retry" if row.status == Status::Interrupted => {
                            row.status = Status::Pending
                        }
                        "cancel" if row.status == Status::Pending => {
                            row.settle(Status::Cancelled, String::new())
                        }
                        "remove" if row.status != Status::Rendering => {
                            rows.retain(|row| row.id != id)
                        }
                        _ => return Err("This queue action is unavailable".into()),
                    }
                }
            }
            Ok(())
        })?;
        self.remove_orphaned_snapshots();
        Ok(())
    }

    /// The export panel's in-memory Try Again owns the failed export's pins
    /// until a retry row starts rendering or the failure is dismissed.
    pub fn retain_failed_pin(&mut self, path: &Path) -> Result<(), String> {
        if let Some(key) = self.pin_key(path) {
            self.panel_pins.insert(key);
        }
        Ok(())
    }

    /// When the panel retry is superseded, succeeds or is cancelled, the host
    /// releases its ownership and the failed row's; active retry rows that
    /// share the directory still keep it alive through their own references.
    pub fn release_failed_pin(&mut self, path: &Path) -> Result<(), String> {
        let Some(key) = self.pin_key(path) else {
            return Ok(());
        };
        self.panel_pins.remove(&key);
        let pin = PinDirectory::new(&key);
        self.change(|index| {
            for row in &mut index.rows {
                if row.status == Status::Failed && row.pin_directory.as_ref() == Some(&pin) {
                    row.pin_directory = None;
                }
            }
            Ok(())
        })
    }

    pub fn cancelled(&self, id: u64) -> bool {
        self.index
            .rows
            .iter()
            .any(|row| row.id == id && row.details.cancel)
    }

    pub fn progress(&mut self, id: u64, progress: f64) {
        if let Ok(row) = find_row(&mut self.index.rows, id) {
            row.details.progress = progress.clamp(0., 1.);
        }
    }

    pub fn completed_path(&self, id: u64) -> Option<PathBuf> {
        self.index
            .rows
            .iter()
            .find(|row| {
                row.id == id
                    && row.status == Status::Done
                    && !row.details.destination.as_os_str().is_empty()
            })
            .map(|row| row.details.destination.clone())
    }

    pub fn projection(&self) -> Value {
        let rows: Vec<_> = self.index.rows.iter().map(|row| {
            json!({
                "id": row.id, "name": row.name, "status": row.status, "finishedAt": row.finished_at,
                "format": row.details.format, "profile": row.details.profile,
                "path": row.details.destination.to_string_lossy(), "error": row.details.error,
                "progress": if row.status == Status::Done { 1. } else { row.details.progress },
            })
        }).collect();
        json!(rows)
    }
}

fn find_row(rows: &mut [Row], id: u64) -> Result<&mut Row, String> {
    rows.iter_mut()
        .find(|row| row.id == id)
        .ok_or_else(|| "Queue job missing".into())
}

fn write_atomic(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<&File>) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let parent = path.parent().ok_or("Missing render queue directory")?;
    fs::create_dir_all(parent)?;
    let temp = tempfile::NamedTempFile::new_in(parent)?;
    let mut writer = BufWriter::new(temp.as_file());
    write(&mut writer)?;
    writer.flush()?;
    drop(writer);
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_queue_watchdog_can_post_work_while_disk_worker_is_busy() {
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let store = Store::open(path.clone());
        let caller = std::thread::current().id();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let blocked = store.submit(move |_| {
            assert_ne!(std::thread::current().id(), caller);
            entered_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            Ok(())
        });
        entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let began = Instant::now();
        let add = store.submit(|queue| queue.add(json!({"name":"Waiting"})));
        let list = store.submit(|queue| Ok(queue.projection()));
        assert!(began.elapsed() < Duration::from_secs(1));
        assert!(!path.exists());
        assert!(list.is_empty());
        release_tx.send(()).unwrap();
        blocked.recv_blocking().unwrap().unwrap();
        assert_eq!(add.recv_blocking().unwrap().unwrap(), 1);
        assert_eq!(list.recv_blocking().unwrap().unwrap()[0]["name"], "Waiting");
    }

    #[test]
    fn export_queue_migrates_legacy_jobs_without_retaining_finished_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let legacy = json!([
            {"id": 1, "status": "Done", "finished_at": 100, "input": {
                "name": "Completed", "document": "private finished input", "destination": "/private/completed.mp4"
            }},
            {"id": 2, "status": "Pending", "input": {"name": "Waiting", "document": "frozen source"}},
            {"id": 3, "status": "Rendering", "input": {"name": "Was rendering"}}
        ]);
        fs::write(&path, legacy.to_string()).unwrap();
        let mut queue = Queue::load(path.clone());
        assert!(queue.load_error.is_none());
        assert!(!queue.snapshot_path(1).exists());
        assert!(queue.snapshot_path(3).exists());
        assert!(queue.take_pending().unwrap().is_none());
        let index = fs::read_to_string(&path).unwrap();
        assert!(!index.contains("private"));
        assert!(!index.contains("frozen source"));
        assert_eq!(queue.projection()[1]["status"], "Interrupted");
        assert_eq!(queue.projection()[2]["status"], "Interrupted");
        queue.action(2, "retry").unwrap();
        assert_eq!(
            queue.take_pending().unwrap().unwrap(),
            (2, legacy[1]["input"].clone())
        );
        queue.finish(2, "Failed", "Missing media".into()).unwrap();
        assert!(!queue.snapshot_path(2).exists());
        queue.action(3, "remove").unwrap();
        assert!(!queue.snapshot_path(3).exists());
        assert_eq!(queue.add(json!({"name":"New export"})).unwrap(), 4);
    }

    #[test]
    fn export_queue_index_stays_small_and_keeps_only_twenty_history_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut queue = Queue::load(path.clone());
        let contents = "frozen-project-data".repeat(8_192);
        for index in 0..50 {
            let id = queue
                .add(json!({"name": format!("Export {index}"), "document": contents}))
                .unwrap();
            queue.finish(id, "Done", String::new()).unwrap();
        }
        let index = std::fs::read_to_string(&path).unwrap();
        assert!(
            index.len() <= 64 * 1024,
            "queue index is {} bytes",
            index.len()
        );
        assert!(!index.contains("frozen-project-data"));
        let rows = Queue::load(path).projection();
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 20);
        assert_eq!(rows.last().unwrap()["name"], "Export 49");
    }

    #[test]
    fn export_queue_keeps_a_waiting_project_outside_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut queue = Queue::load(path.clone());
        let id = queue
            .add(json!({"name": "Export", "document": "frozen-project-data"}))
            .unwrap();
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("frozen-project-data")
        );
        let snapshot = dir
            .path()
            .join("render-jobs")
            .join(format!("{id}.pmv-snapshot"));
        assert!(
            std::fs::read_to_string(&snapshot)
                .unwrap()
                .contains("frozen-project-data")
        );
        queue.finish(id, "Cancelled", String::new()).unwrap();
        assert!(!snapshot.exists());
    }

    #[test]
    fn export_queue_does_not_start_waiting_jobs_from_an_earlier_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut queue = Queue::load(path.clone());
        let running = queue.add(json!({"name": "Rendering"})).unwrap();
        queue.take_pending().unwrap();
        let waiting = queue.add(json!({"name": "Waiting"})).unwrap();
        let mut queue = Queue::load(path);
        assert_eq!(queue.projection()[0]["status"], "Interrupted");
        assert_eq!(queue.projection()[1]["status"], "Interrupted");
        assert!(queue.take_pending().unwrap().is_none());
        queue.action(waiting, "retry").unwrap();
        assert_eq!(queue.take_pending().unwrap().unwrap().0, waiting);
        queue.action(running, "remove").unwrap();
    }

    #[test]
    fn round_trip_order_cancel_and_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut q = Queue::load(path.clone());
        let a = q.add(json!({"name":"First", "document":"frozen"})).unwrap();
        let b = q.add(json!({"name":"Second"})).unwrap();
        let c = q.add(json!({"name":"Third"})).unwrap();
        assert_eq!(q.take_pending().unwrap().unwrap().0, a);
        assert!(q.take_pending().unwrap().is_none());
        q.finish(a, "Failed", "Missing media".into()).unwrap();
        assert!(q.action(a, "retry").is_err());
        q.action(b, "cancel").unwrap();
        assert!(q.index.rows.iter().find(|r| r.id == b).unwrap().finished_at > 0);
        assert_eq!(q.take_pending().unwrap().unwrap().0, c);
        q.action(c, "cancel").unwrap();
        assert!(q.cancelled(c));
        q.finish(c, "Cancelled", String::new()).unwrap();
        let loaded = Queue::load(path);
        assert_eq!(loaded.projection()[0]["name"], "First");
        assert_eq!(loaded.projection()[0]["status"], "Failed");
        assert!(loaded.projection()[0]["finishedAt"].as_u64().unwrap() > 0);
        assert!(loaded.projection()[0].get("document").is_none());
        assert!(!loaded.snapshot_path(a).exists());
        q.action(b, "remove").unwrap();
        assert_eq!(q.index.rows.len(), 2);
    }
    #[test]
    fn pending_order_can_change_while_a_job_renders_and_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("queue.json");
        let mut queue = Queue::load(file.clone());
        let done = queue.add(json!({"name":"Previous export"})).unwrap();
        queue.take_pending().unwrap();
        queue.finish(done, "Done", String::new()).unwrap();
        let running = queue.add(json!({"name":"Current export"})).unwrap();
        let first = queue.add(json!({"name":"First waiting"})).unwrap();
        let second = queue.add(json!({"name":"Second waiting"})).unwrap();
        assert_eq!(queue.take_pending().unwrap().unwrap().0, running);
        assert!(queue.action(running, "moveDown").is_err());
        assert!(queue.action(done, "moveDown").is_err());
        queue.action(second, "moveUp").unwrap();
        assert_eq!(
            queue
                .index
                .rows
                .iter()
                .map(|row| row.id)
                .collect::<Vec<_>>(),
            [done, running, second, first]
        );
        assert_eq!(queue.index.rows[1].status, Status::Rendering);
        assert!(queue.take_pending().unwrap().is_none());
        assert_eq!(
            Queue::load(file)
                .index
                .rows
                .iter()
                .map(|row| row.id)
                .collect::<Vec<_>>(),
            [done, running, second, first]
        );
        queue.finish(running, "Done", String::new()).unwrap();
        assert_eq!(queue.take_pending().unwrap().unwrap().0, second);
    }

    #[test]
    fn relaunch_restores_interrupted_job_for_explicit_retry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut q = Queue::load(path.clone());
        let id = q
            .add(json!({"name":"Interrupted", "document": "frozen"}))
            .unwrap();
        q.take_pending().unwrap();
        q.progress(id, 0.75);
        drop(q);
        let mut q = Queue::load(path);
        assert_eq!(q.index.rows[0].status, Status::Interrupted);
        assert_eq!(q.index.rows[0].details.progress, 0.);
        assert!(q.take_pending().unwrap().is_none());
        q.action(id, "retry").unwrap();
        let (taken, input) = q.take_pending().unwrap().unwrap();
        assert_eq!(taken, id);
        assert_eq!(input["document"], "frozen");
    }
    #[test]
    fn cancelling_a_running_job_waits_for_settlement_before_the_next_job() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::load(dir.path().join("queue.json"));
        let first = q.add(json!({"name":"First"})).unwrap();
        let second = q.add(json!({"name":"Second"})).unwrap();
        q.take_pending().unwrap();
        assert!(q.action(first, "remove").is_err());
        assert!(q.action(first, "retry").is_err());
        q.action(first, "cancel").unwrap();
        assert!(q.cancelled(first));
        assert!(q.take_pending().unwrap().is_none());
        q.finish(first, "Cancelled", String::new()).unwrap();
        assert_eq!(q.take_pending().unwrap().unwrap().0, second);
    }
    #[test]
    fn clear_history_keeps_pending_and_running_jobs_and_completion_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::load(dir.path().join("queue.json"));
        let done = q.add(json!({"name":"Done"})).unwrap();
        q.take_pending().unwrap();
        q.finish(done, "Done", String::new()).unwrap();
        assert!(q.index.rows[0].finished_at > 0);
        let running = q.add(json!({"name":"Running"})).unwrap();
        q.take_pending().unwrap();
        let pending = q.add(json!({"name":"Pending"})).unwrap();
        q.action(0, "clear").unwrap();
        assert_eq!(
            q.index.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![running, pending]
        );
    }
    #[test]
    fn export_queue_index_write_failure_rolls_back_the_new_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut queue = Queue::load(path.clone());
        fs::create_dir(&path).unwrap();
        assert!(
            queue
                .add(json!({"name":"New export", "document":"frozen"}))
                .is_err()
        );
        assert!(queue.index.rows.is_empty());
        assert!(!queue.snapshot_path(1).exists());
        fs::remove_dir(&path).unwrap();
        assert_eq!(queue.add(json!({"name":"Retry"})).unwrap(), 1);
    }

    #[test]
    fn broken_store_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        std::fs::write(&path, b"broken").unwrap();
        let mut q = Queue::load(path.clone());
        assert!(q.add(json!({})).is_err());
        assert!(q.index.rows.is_empty());
        assert_eq!(std::fs::read(path).unwrap(), b"broken");
    }

    fn pinned_input(pin: &Path) -> Value {
        json!({
            "name": "Pinned export",
            "document": "frozen",
            "pinDirectory": pin.to_string_lossy(),
        })
    }

    fn plant_pin(root: &Path, name: &str) -> PathBuf {
        let pin = root
            .join("render-jobs")
            .join(format!("export-media-{name}"));
        fs::create_dir_all(&pin).unwrap();
        fs::write(pin.join("media"), b"frozen media").unwrap();
        pin
    }

    #[test]
    fn completing_a_job_removes_its_pinned_media() {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = Queue::load(dir.path().join("queue.json"));
        let pin = plant_pin(dir.path(), "complete");
        let id = queue.add(pinned_input(&pin)).unwrap();
        queue.finish(id, "Done", String::new()).unwrap();
        assert!(!pin.exists());
    }

    #[test]
    fn cancelling_a_job_removes_its_pinned_media() {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = Queue::load(dir.path().join("queue.json"));
        let pending_pin = plant_pin(dir.path(), "pending-cancel");
        let pending = queue.add(pinned_input(&pending_pin)).unwrap();
        queue.action(pending, "cancel").unwrap();
        assert!(!pending_pin.exists());

        let running_pin = plant_pin(dir.path(), "running-cancel");
        let running = queue.add(pinned_input(&running_pin)).unwrap();
        queue.take_pending().unwrap();
        queue.action(running, "cancel").unwrap();
        assert!(running_pin.exists(), "a running render still owns its pins");
        queue.finish(running, "Cancelled", String::new()).unwrap();
        assert!(!running_pin.exists());
    }

    #[test]
    fn removing_a_failed_row_removes_its_pinned_media() {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = Queue::load(dir.path().join("queue.json"));
        let pin = plant_pin(dir.path(), "failed");
        let id = queue.add(pinned_input(&pin)).unwrap();
        queue
            .finish(id, "Failed", "encoder stopped".into())
            .unwrap();
        assert!(pin.exists(), "a failed export's Try Again keeps its pins");
        queue.action(id, "remove").unwrap();
        assert!(!pin.exists());
    }

    #[test]
    fn a_successful_retry_releases_the_failed_row_pins_it_reused() {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = Queue::load(dir.path().join("queue.json"));
        let pin = plant_pin(dir.path(), "retried");
        let failed = queue.add(pinned_input(&pin)).unwrap();
        queue
            .finish(failed, "Failed", "encoder stopped".into())
            .unwrap();
        let retry = queue.add_rendering(pinned_input(&pin)).unwrap();
        queue.finish(retry, "Done", String::new()).unwrap();
        assert!(!pin.exists());
    }

    #[test]
    fn restarting_without_a_panel_retry_sweeps_failed_and_orphaned_pins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut queue = Queue::load(path.clone());
        let failed_pin = plant_pin(dir.path(), "failed-before-restart");
        let failed = queue.add(pinned_input(&failed_pin)).unwrap();
        queue
            .finish(failed, "Failed", "encoder stopped".into())
            .unwrap();
        assert!(failed_pin.exists());
        drop(queue);
        let orphan = plant_pin(dir.path(), "orphaned");
        let _queue = Queue::load(path);
        assert!(!failed_pin.exists());
        assert!(!orphan.exists());
    }

    #[test]
    fn panel_retry_ownership_survives_row_removal_until_released() {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = Queue::load(dir.path().join("queue.json"));
        let pin = plant_pin(dir.path(), "panel-retry");
        let failed = queue.add(pinned_input(&pin)).unwrap();
        queue
            .finish(failed, "Failed", "encoder stopped".into())
            .unwrap();
        queue.retain_failed_pin(&pin).unwrap();
        queue.action(failed, "remove").unwrap();
        assert!(pin.exists(), "the panel retry still owns the pins");
        queue.release_failed_pin(&pin).unwrap();
        assert!(!pin.exists());
    }

    #[test]
    fn starting_a_retry_transfers_panel_pin_ownership_to_the_retry_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = Queue::load(dir.path().join("queue.json"));
        let pin = plant_pin(dir.path(), "panel-transfer");
        let failed = queue.add(pinned_input(&pin)).unwrap();
        queue
            .finish(failed, "Failed", "encoder stopped".into())
            .unwrap();
        queue.retain_failed_pin(&pin).unwrap();
        queue.action(failed, "remove").unwrap();
        let retry = queue.add_rendering(pinned_input(&pin)).unwrap();
        assert!(!queue.panel_pins.contains(&pin));
        queue.release_failed_pin(&pin).unwrap();
        assert!(pin.exists(), "the rendering retry row owns the pins");
        queue.finish(retry, "Done", String::new()).unwrap();
        assert!(!pin.exists());
    }

    fn cwd_scratch(test: &str) -> (PathBuf, PathBuf) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!("pm-queue-{test}-{}-{nanos}", std::process::id());
        let absolute = std::env::current_dir().unwrap().join(&name);
        fs::create_dir_all(&absolute).unwrap();
        (absolute, PathBuf::from(name))
    }

    #[test]
    fn pin_lookup_survives_relative_then_absolute_profile_paths() {
        let (absolute, relative) = cwd_scratch("relative");
        let pin_relative = relative.join("render-jobs").join("export-media-relative");
        let pin_absolute = absolute.join("render-jobs").join("export-media-relative");
        {
            let mut queue = Queue::load(relative.join("queue.json"));
            fs::create_dir_all(&pin_relative).unwrap();
            fs::write(pin_relative.join("media"), b"frozen media").unwrap();
            queue.add(pinned_input(&pin_relative)).unwrap();
        }
        let queue = Queue::load(absolute.join("queue.json"));
        assert!(
            pin_absolute.exists(),
            "the live pin survived the path spelling change"
        );
        let index = fs::read_to_string(absolute.join("queue.json")).unwrap();
        assert!(
            index.contains("render-jobs/export-media-relative"),
            "{index}"
        );
        drop(queue);
        fs::remove_dir_all(absolute).unwrap();
    }

    #[test]
    fn legacy_and_metadataless_jobs_keep_pins_while_unreferenced_orphans_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_pin = plant_pin(dir.path(), "legacy");
        let orphan = plant_pin(dir.path(), "orphan");
        let legacy = json!([
            {"id": 1, "status": "Rendering", "input": pinned_input(&legacy_pin)}
        ]);
        let path = dir.path().join("queue.json");
        fs::write(&path, legacy.to_string()).unwrap();
        let queue = Queue::load(path.clone());
        assert!(
            legacy_pin.exists(),
            "a legacy job's pin is still referenced"
        );
        assert!(!orphan.exists(), "an unreferenced pin directory is swept");
        drop(queue);

        let mut queue = Queue::load(path.clone());
        let recovered_pin = plant_pin(dir.path(), "recovered");
        let id = queue.add(pinned_input(&recovered_pin)).unwrap();
        let mut index: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        index["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"].as_u64() == Some(id))
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("pin_directory");
        fs::write(&path, index.to_string()).unwrap();
        drop(queue);
        let _queue = Queue::load(path);
        assert!(
            recovered_pin.exists(),
            "the snapshot restored the pin reference"
        );
    }

    #[cfg(unix)]
    #[test]
    fn pin_sweep_never_follows_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let outside_pin = outside.join("export-media-outside");
        fs::create_dir_all(&outside_pin).unwrap();
        fs::write(outside_pin.join("media"), b"outside").unwrap();

        let linked_profile = dir.path().join("linked-profile");
        fs::create_dir_all(&linked_profile).unwrap();
        std::os::unix::fs::symlink(&outside, linked_profile.join("render-jobs")).unwrap();
        let _queue = Queue::load(linked_profile.join("queue.json"));
        assert!(
            outside_pin.exists(),
            "a symlinked render-jobs directory is not followed"
        );

        let profile = dir.path().join("profile");
        let jobs = profile.join("render-jobs");
        fs::create_dir_all(&jobs).unwrap();
        std::os::unix::fs::symlink(&outside_pin, jobs.join("export-media-link")).unwrap();
        let _queue = Queue::load(profile.join("queue.json"));
        assert!(
            outside_pin.exists(),
            "a symlinked pin candidate is not followed"
        );
        assert!(jobs.join("export-media-link").symlink_metadata().is_ok());
    }

    #[test]
    fn failed_finish_save_keeps_the_snapshot_and_pins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut queue = Queue::load(path.clone());
        let pin = plant_pin(dir.path(), "failed-save");
        let id = queue.add(pinned_input(&pin)).unwrap();
        queue.take_pending().unwrap();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(queue.finish(id, "Done", String::new()).is_err());
        assert!(queue.snapshot_path(id).exists());
        assert!(pin.exists());
    }

    #[cfg(unix)]
    #[test]
    fn completed_path_preserves_non_utf8_destination_bytes() {
        use std::os::unix::ffi::OsStringExt;
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::load(dir.path().join("queue.json"));
        let destination = dir
            .path()
            .join(std::ffi::OsString::from_vec(b"export-\xff.mp4".to_vec()));
        let bytes: Vec<u8> = destination.as_os_str().as_encoded_bytes().to_vec();
        let id = q
            .add(json!({
                "name":"Non UTF-8",
                "destination": destination.to_string_lossy(),
                "destinationBytes": bytes,
            }))
            .unwrap();
        q.finish(id, "Done", String::new()).unwrap();
        assert_eq!(q.completed_path(id), Some(destination));
    }
}
