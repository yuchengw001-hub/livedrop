//! Metadata is available immediately; verified content becomes available later.
//! Blocking content reads are permitted only in the Shell's async operation.
use crate::{
    bundle::{self, Description},
    Result,
};
use std::{
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
pub struct VirtualFiles {
    pub entries: Vec<Description>,
    state: Mutex<State>,
    changed: Condvar,
    pub in_operation: AtomicBool,
    pub finished: AtomicBool,
    pub async_mode: AtomicBool,
}
enum State {
    Pending,
    Ready(PathBuf),
    Cancelled,
}
impl VirtualFiles {
    pub fn new(entries: Vec<Description>) -> Result<Arc<Self>> {
        bundle::validate_description(&entries)?;
        Ok(Arc::new(Self {
            entries,
            state: Mutex::new(State::Pending),
            changed: Condvar::new(),
            in_operation: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            async_mode: AtomicBool::new(true),
        }))
    }
    pub fn ready(&self, root: PathBuf) -> Result<()> {
        let actual = bundle::describe(
            &self
                .entries
                .iter()
                .filter(|e| e.parts.len() == 1)
                .map(|e| root.join(&e.parts[0]))
                .collect::<Vec<_>>(),
            &AtomicBool::new(false),
        )?;
        if actual != self.entries {
            self.cancel();
            return Err("source folder changed after description".into());
        }
        let mut state = self.state.lock().unwrap();
        if matches!(*state, State::Cancelled) {
            return Err("virtual file session cancelled".into());
        }
        *state = State::Ready(root);
        self.changed.notify_all();
        Ok(())
    }
    pub fn cancel(&self) {
        *self.state.lock().unwrap() = State::Cancelled;
        self.changed.notify_all();
    }
    pub fn is_ready(&self) -> bool {
        matches!(*self.state.lock().unwrap(), State::Ready(_))
    }
    pub fn is_cancelled(&self) -> bool {
        matches!(*self.state.lock().unwrap(), State::Cancelled)
    }
    pub fn file(
        &self,
        index: usize,
        allow_wait: bool,
        alive: impl Fn() -> bool,
    ) -> Result<PathBuf> {
        let e = self
            .entries
            .get(index)
            .ok_or("invalid virtual file index")?;
        if e.directory {
            return Err("directory has no content stream".into());
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut state = self.state.lock().unwrap();
        loop {
            if !alive() {
                return Err("session disconnected, sharing paused, or drag ended".into());
            }
            match &*state {
                State::Ready(root) => {
                    return Ok(e.parts.iter().fold(root.clone(), |p, n| p.join(n)))
                }
                State::Cancelled => return Err("virtual file cancelled".into()),
                State::Pending if !allow_wait => {
                    return Err("file content pending; synchronous target not supported".into())
                }
                _ => {}
            }
            if Instant::now() >= deadline {
                drop(state);
                self.cancel();
                return Err("virtual file preparation timeout".into());
            }
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap()
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::{atomic::Ordering::SeqCst, mpsc},
        time::Instant,
    };
    fn metadata() -> Vec<Description> {
        vec![
            Description {
                parts: vec!["folder".into()],
                directory: true,
                size: 0,
            },
            Description {
                parts: vec!["folder".into(), "file.txt".into()],
                directory: false,
                size: 5,
            },
        ]
    }
    #[test]
    fn metadata_is_immediate_ui_never_waits_and_cancel_wakes_async_reader() {
        let files = VirtualFiles::new(metadata()).unwrap();
        assert_eq!(files.entries[1].size, 5);
        let before = Instant::now();
        assert!(files.file(1, false, || true).is_err());
        assert!(before.elapsed() < Duration::from_millis(100));
        let copy = files.clone();
        let (tx, rx) = mpsc::channel();
        let thread =
            std::thread::spawn(move || tx.send(copy.file(1, true, || true).is_err()).unwrap());
        files.cancel();
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap());
        thread.join().unwrap();
        assert!(files.file(1, true, || true).is_err());
    }
    #[test]
    fn verified_content_wakes_reader_and_changed_manifest_is_rejected() {
        let root = std::env::temp_dir().join(format!(
            "ldvirtual-{}",
            crate::protocol::random_id().unwrap()
        ));
        fs::create_dir_all(root.join("folder")).unwrap();
        fs::write(root.join("folder/file.txt"), b"hello").unwrap();
        let files = VirtualFiles::new(metadata()).unwrap();
        let reader = files.clone();
        let task = std::thread::spawn(move || reader.file(1, true, || true).unwrap());
        files.ready(root.clone()).unwrap();
        assert_eq!(fs::read(task.join().unwrap()).unwrap(), b"hello");
        assert!(files.file(1, false, || false).is_err());
        let changed = VirtualFiles::new(metadata()).unwrap();
        fs::write(root.join("folder/file.txt"), b"different").unwrap();
        assert!(changed.ready(root.clone()).is_err());
        assert!(!changed.is_ready());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn dead_drag_transaction_interrupts_pending_content_wait() {
        let files = VirtualFiles::new(metadata()).unwrap();
        let alive = Arc::new(AtomicBool::new(true));
        let reader = files.clone();
        let flag = alive.clone();
        let (tx, rx) = mpsc::channel();
        let (entered_tx, entered_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let notified = AtomicBool::new(false);
            tx.send(
                reader
                    .file(1, true, || {
                        if !notified.swap(true, SeqCst) {
                            let _ = entered_tx.send(());
                        }
                        flag.load(SeqCst)
                    })
                    .is_err(),
            )
            .unwrap()
        });
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        alive.store(false, SeqCst);
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap());
    }
}
