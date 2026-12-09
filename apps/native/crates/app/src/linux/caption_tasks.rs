//! Generate Captions rows in Linux Background Tasks. The queue model is the
//! shared `pm_promedia` one; execution stays here because Linux does not yet
//! have the macOS export coordinator/pro-media services.

use pm_promedia::tasks::{BackgroundTasks, ProgressUnit, TaskKind, TaskSpec};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, atomic::AtomicBool};

pub(crate) fn tasks() -> Arc<Mutex<BackgroundTasks>> {
    static TASKS: OnceLock<Arc<Mutex<BackgroundTasks>>> = OnceLock::new();
    TASKS.get_or_init(Arc::default).clone()
}

fn cancellers() -> &'static Mutex<HashMap<u64, Arc<AtomicBool>>> {
    static CANCELLERS: OnceLock<Mutex<HashMap<u64, Arc<AtomicBool>>>> = OnceLock::new();
    CANCELLERS.get_or_init(Default::default)
}

/// Cancel exactly the captions job owning a Background Tasks row.
pub(crate) fn cancel(id: u64) -> bool {
    match cancellers().lock().unwrap().get(&id) {
        Some(cancel) => {
            cancel.store(true, std::sync::atomic::Ordering::Release);
            true
        }
        None => false,
    }
}

/// A running captions job's row and cancellation flag.
#[derive(Clone)]
pub(crate) struct CaptionTask {
    ticket: pm_promedia::tasks::Ticket,
    pub(crate) cancel: Arc<AtomicBool>,
}

impl CaptionTask {
    pub(crate) fn begin(title: String, project: &str, total: u64) -> Result<Self, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let tasks = tasks();
        let mut tasks = tasks.lock().unwrap();
        let id = tasks
            .enqueue(
                project.into(),
                project.into(),
                TaskSpec {
                    title,
                    kind: TaskKind::Captions,
                    unit: ProgressUnit::Seconds,
                    priority: 0,
                    total,
                },
            )
            .map_err(|error| format!("{error:?}"))?;
        let ticket = tasks
            .start_next()
            .filter(|ticket| ticket.id == id)
            .ok_or("Captions task did not start")?;
        cancellers().lock().unwrap().insert(id.0, cancel.clone());
        Ok(Self { ticket, cancel })
    }

    pub(crate) fn progress(&self, seconds: u64, total: u64) {
        let tasks = tasks();
        let mut tasks = tasks.lock().unwrap();
        let done = tasks.get(self.ticket.id).map_or(0, |task| task.completed);
        let _ = tasks.progress(self.ticket, seconds.max(done).min(total), total);
    }

    pub(crate) fn finish(self, result: Result<(), String>) {
        cancellers().lock().unwrap().remove(&self.ticket.id.0);
        let tasks = tasks();
        let mut tasks = tasks.lock().unwrap();
        if self.cancel.load(std::sync::atomic::Ordering::Acquire) {
            let _ = tasks
                .cancel(self.ticket.id)
                .and_then(|_| tasks.settle_control(self.ticket));
        } else {
            let _ = tasks.finish(self.ticket, result.map_err(|error| error.into()));
        }
    }

    #[cfg(test)]
    pub(crate) fn id(&self) -> pm_promedia::tasks::TaskId {
        self.ticket.id
    }
}

#[cfg(test)]
pub(crate) fn reset_for_tests() {
    *tasks().lock().unwrap() = BackgroundTasks::default();
    cancellers().lock().unwrap().clear();
}

/// Serializes every test touching these process-global rows, here and in the
/// editor tests: parallel tests must never erase each other's live rows.
#[cfg(test)]
pub(crate) fn test_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(Default::default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_promedia::tasks::TaskState;

    #[test]
    fn a_captions_row_progresses_and_cancels_exactly_its_job() {
        let _serial = test_lock().lock().unwrap();
        reset_for_tests();
        let task = CaptionTask::begin("Interview".into(), "project", 10).unwrap();
        let id = task.id();
        task.progress(4, 10);
        {
            let tasks = tasks();
            let row = tasks.lock().unwrap().get(id).unwrap().clone();
            assert_eq!(row.kind, TaskKind::Captions);
            assert_eq!(row.completed, 4);
            assert_eq!(row.total, 10);
        }
        assert!(cancel(id.0));
        assert!(task.cancel.load(std::sync::atomic::Ordering::Acquire));
        task.finish(Err("cancelled".into()));
        let tasks = tasks();
        assert_eq!(
            tasks.lock().unwrap().get(id).unwrap().state,
            TaskState::Cancelled
        );
        assert!(!cancel(id.0));
    }
}
