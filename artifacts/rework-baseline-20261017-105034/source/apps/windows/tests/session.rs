use base64::{engine::general_purpose::STANDARD, Engine as _};
use livedrop_windows::{
    engine::{Command, Desktop, Engine, Hook, Settings},
    link::{Identity, Peer},
    protocol::{self, Input, Screen, LOCAL, RECEIVING, SENDING},
    Result,
};
use std::{
    fs,
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
#[derive(Default)]
struct MemoryDesktop {
    events: Mutex<Vec<Input>>,
    clip: Mutex<String>,
    sequence: AtomicU64,
    writes: AtomicUsize,
    releases: AtomicUsize,
    busy: AtomicBool,
}
impl Desktop for MemoryDesktop {
    fn screen(&self) -> Screen {
        Screen {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }
    fn cursor(&self) -> (i32, i32) {
        (960, 540)
    }
    fn warp(&self, _: i32, _: i32) -> Result<()> {
        Ok(())
    }
    fn inject(&self, event: &Input) -> Result<()> {
        self.events.lock().unwrap().push(event.clone());
        Ok(())
    }
    fn release_all(&self) {
        self.releases.fetch_add(1, SeqCst);
    }
    fn clipboard_sequence(&self) -> u64 {
        self.sequence.load(SeqCst)
    }
    fn clipboard_get(&self) -> Result<Option<String>> {
        if self.busy.load(SeqCst) {
            return Err("synthetic clipboard busy".into());
        }
        Ok(Some(self.clip.lock().unwrap().clone()))
    }
    fn clipboard_set(&self, text: &str) -> Result<()> {
        if self.busy.load(SeqCst) {
            return Err("synthetic clipboard busy".into());
        }
        *self.clip.lock().unwrap() = text.into();
        self.sequence.fetch_add(1, SeqCst);
        self.writes.fetch_add(1, SeqCst);
        Ok(())
    }
}
struct Pair {
    a: Engine,
    b: Engine,
    ad: Arc<MemoryDesktop>,
    bd: Arc<MemoryDesktop>,
    root: PathBuf,
    sb: Settings,
}
fn wait(label: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out: {label}");
        thread::sleep(Duration::from_millis(5));
    }
}
fn port() -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap()
}
impl Pair {
    fn new(input_b: bool) -> Self {
        let root = std::env::temp_dir().join(format!(
            "livedrop-session-{}",
            protocol::random_id().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        let ia = Identity::generate().unwrap();
        let ib = Identity::generate().unwrap();
        let sa = Settings {
            name: "A".into(),
            listen: port(),
            receive_dir: root.join("A"),
            allow_input: true,
            clipboard: 3,
            auto_accept: true,
            ..Settings::default()
        };
        let mut sb = Settings {
            name: "B".into(),
            listen: port(),
            receive_dir: root.join("B"),
            allow_input: input_b,
            clipboard: 3,
            auto_accept: true,
            ..Settings::default()
        };
        while sb.listen == sa.listen {
            sb.listen = port();
        }
        let pa = Peer {
            name: "A".into(),
            address: sa.listen,
            cert: STANDARD.encode(&ia.cert),
        };
        let pb = Peer {
            name: "B".into(),
            address: sb.listen,
            cert: STANDARD.encode(&ib.cert),
        };
        let ad = Arc::new(MemoryDesktop::default());
        let bd = Arc::new(MemoryDesktop::default());
        let a = Engine::start(ia, sa.clone(), Some(pb), ad.clone());
        let b = Engine::start(ib, sb.clone(), Some(pa), bd.clone());
        wait("listeners", || {
            a.shared.view.lock().unwrap().status.starts_with("等待")
                && b.shared.view.lock().unwrap().status.starts_with("等待")
        });
        a.commands.send(Command::Connect).unwrap();
        wait("mutual TLS connection", || {
            a.shared.connected.load(SeqCst) && b.shared.connected.load(SeqCst)
        });
        Self {
            a,
            b,
            ad,
            bd,
            root,
            sb,
        }
    }
    fn begin(&self) {
        self.a
            .hooks
            .send(Hook::Begin {
                right: true,
                fraction: 32768,
            })
            .unwrap();
        wait("control granted", || {
            self.a.shared.mode.load(SeqCst) == SENDING
                && self.b.shared.mode.load(SeqCst) == RECEIVING
        });
    }
    fn complete(&self, name: &str) {
        wait("verified file completion", || {
            self.a
                .shared
                .view
                .lock()
                .unwrap()
                .transfers
                .iter()
                .any(|f| f.name == name && f.state.starts_with("完成"))
        });
    }
}
impl Drop for Pair {
    fn drop(&mut self) {
        self.a.shared.cut.store(true, SeqCst);
        self.b.shared.cut.store(true, SeqCst);
        let _ = self.a.commands.send(Command::Disconnect);
        let _ = self.b.commands.send(Command::Disconnect); /* Engines drop after this method. Temp files intentionally retained if a test fails. */
    }
}

#[test]
fn encrypted_control_and_disconnect_release() {
    let pair = Pair::new(true);
    pair.begin();
    let count = pair.bd.releases.load(SeqCst);
    pair.a
        .hooks
        .send(Hook::Event(Input::Key {
            vk: 135,
            scan: 0,
            extended: false,
            down: true,
        }))
        .unwrap();
    wait("key delivered", || {
        pair.bd.events.lock().unwrap().iter().any(|e| {
            matches!(
                e,
                Input::Key {
                    vk: 135,
                    down: true,
                    ..
                }
            )
        })
    });
    pair.a.commands.send(Command::Disconnect).unwrap();
    wait("peer disconnected and released", || {
        !pair.b.shared.connected.load(SeqCst)
            && pair.b.shared.mode.load(SeqCst) == LOCAL
            && pair.bd.releases.load(SeqCst) > count
    });
}
#[test]
fn disabled_input_cannot_be_taken() {
    let pair = Pair::new(false);
    let count = pair.bd.events.lock().unwrap().len();
    pair.a
        .hooks
        .send(Hook::Begin {
            right: true,
            fraction: 1,
        })
        .unwrap();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(pair.a.shared.mode.load(SeqCst), LOCAL);
    assert_eq!(pair.b.shared.mode.load(SeqCst), LOCAL);
    assert_eq!(pair.bd.events.lock().unwrap().len(), count);
}
#[test]
fn clipboard_unicode_no_loop_and_off_switch() {
    let pair = Pair::new(true);
    pair.ad.clipboard_set("中文 clipboard 🔐").unwrap();
    wait("clipboard received", || {
        *pair.bd.clip.lock().unwrap() == "中文 clipboard 🔐"
    });
    thread::sleep(Duration::from_millis(700));
    assert_eq!(pair.ad.writes.load(SeqCst), 1);
    assert_eq!(pair.bd.writes.load(SeqCst), 1);
    let mut off = pair.sb.clone();
    off.clipboard = 0;
    pair.b.commands.send(Command::Settings(off)).unwrap();
    thread::sleep(Duration::from_millis(50));
    pair.ad.clipboard_set("must stay local").unwrap();
    thread::sleep(Duration::from_millis(400));
    assert_eq!(*pair.bd.clip.lock().unwrap(), "中文 clipboard 🔐");
}
#[test]
fn multiple_files_transfer_while_input_remains_live() {
    let pair = Pair::new(true);
    pair.begin();
    let data: Vec<u8> = (0..3 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let file = pair.root.join("large.bin");
    let text = pair.root.join("文字.txt");
    fs::write(&file, &data).unwrap();
    fs::write(&text, b"text").unwrap();
    pair.a
        .commands
        .send(Command::Files(vec![file, text]))
        .unwrap();
    pair.a
        .hooks
        .send(Hook::Event(Input::Move { x: 500, y: 400 }))
        .unwrap();
    wait("mouse delivered during file transfer", || {
        pair.bd
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Input::Move { x: 500, y: 400 }))
    });
    pair.complete("large.bin");
    pair.complete("文字.txt");
    assert_eq!(
        fs::read(pair.sb.receive_dir.join("large.bin")).unwrap(),
        data
    );
    assert_eq!(
        fs::read(pair.sb.receive_dir.join("文字.txt")).unwrap(),
        b"text"
    );
}
#[test]
fn disconnected_file_resumes_and_verifies() {
    let pair = Pair::new(true);
    let data = vec![0x5a; 16 * 1024 * 1024];
    let file = pair.root.join("resume.bin");
    fs::write(&file, &data).unwrap();
    pair.a
        .commands
        .send(Command::Files(vec![file.clone()]))
        .unwrap();
    wait("partial received", || {
        pair.b
            .shared
            .view
            .lock()
            .unwrap()
            .transfers
            .iter()
            .any(|f| f.progress >= 131072 && f.progress < f.size)
    });
    pair.a.commands.send(Command::Disconnect).unwrap();
    wait("disconnected", || {
        !pair.a.shared.connected.load(SeqCst) && !pair.b.shared.connected.load(SeqCst)
    });
    assert!(!pair.sb.receive_dir.join("resume.bin").exists());
    pair.a.commands.send(Command::Connect).unwrap();
    wait("reconnected", || {
        pair.a.shared.connected.load(SeqCst) && pair.b.shared.connected.load(SeqCst)
    });
    pair.a.commands.send(Command::Files(vec![file])).unwrap();
    pair.complete("resume.bin");
    assert_eq!(
        fs::read(pair.sb.receive_dir.join("resume.bin")).unwrap(),
        data
    );
    assert!(pair.a.shared.view.lock().unwrap().transfers.len() >= 2);
}
#[test]
fn revoking_trust_closes_and_prevents_reconnect() {
    let pair = Pair::new(true);
    pair.b.commands.send(Command::Forget).unwrap();
    wait("trust revoked", || {
        !pair.a.shared.connected.load(SeqCst) && !pair.b.shared.connected.load(SeqCst)
    });
    pair.a.commands.send(Command::Connect).unwrap();
    thread::sleep(Duration::from_millis(400));
    assert!(!pair.a.shared.connected.load(SeqCst));
    assert!(!pair.b.shared.connected.load(SeqCst));
}
#[test]
fn cancelling_partial_transfer_preserves_resume_data() {
    let pair = Pair::new(true);
    let data = vec![0x81; 16 * 1024 * 1024];
    let file = pair.root.join("cancel.bin");
    fs::write(&file, &data).unwrap();
    pair.a
        .commands
        .send(Command::Files(vec![file.clone()]))
        .unwrap();
    wait("file sending", || {
        pair.b
            .shared
            .view
            .lock()
            .unwrap()
            .transfers
            .iter()
            .any(|f| f.progress >= 131072 && f.progress < f.size)
    });
    let id = pair
        .a
        .shared
        .view
        .lock()
        .unwrap()
        .transfers
        .last()
        .unwrap()
        .id
        .clone();
    pair.a.commands.send(Command::Cancel(id)).unwrap();
    wait("cancelled on receiver", || {
        pair.b
            .shared
            .view
            .lock()
            .unwrap()
            .transfers
            .iter()
            .any(|f| f.state.contains("取消"))
    });
    assert!(!pair.sb.receive_dir.join("cancel.bin").exists());
    pair.a.commands.send(Command::Files(vec![file])).unwrap();
    pair.complete("cancel.bin");
    assert_eq!(
        fs::read(pair.sb.receive_dir.join("cancel.bin")).unwrap(),
        data
    );
}
#[test]
fn repeated_copy_same_text_is_delivered_again() {
    let pair = Pair::new(true);
    let mut rx = pair.sb.clone();
    rx.clipboard = 2;
    pair.b.commands.send(Command::Settings(rx)).unwrap();
    thread::sleep(Duration::from_millis(50));
    pair.ad.clipboard_set("repeat").unwrap();
    wait("first copy", || *pair.bd.clip.lock().unwrap() == "repeat");
    pair.bd.clipboard_set("local replacement").unwrap();
    pair.ad.clipboard_set("repeat").unwrap();
    wait("same text copied again", || {
        *pair.bd.clip.lock().unwrap() == "repeat"
    });
}
#[test]
fn clipboard_contention_retries_without_disconnecting_input() {
    let pair = Pair::new(true);
    pair.bd.busy.store(true, SeqCst);
    pair.ad.clipboard_set("retry after clipboard busy").unwrap();
    thread::sleep(Duration::from_millis(700));
    assert!(pair.a.shared.connected.load(SeqCst) && pair.b.shared.connected.load(SeqCst));
    pair.bd.busy.store(false, SeqCst);
    wait("clipboard retry", || {
        *pair.bd.clip.lock().unwrap() == "retry after clipboard busy"
    });
}
#[test]
fn maximum_escaped_text_fits_bounded_protocol() {
    let pair = Pair::new(true);
    let text = "\u{0001}".repeat(65536);
    pair.ad.clipboard_set(&text).unwrap();
    wait("maximum escaped clipboard", || {
        *pair.bd.clip.lock().unwrap() == text
    });
    assert!(pair.a.shared.connected.load(SeqCst) && pair.b.shared.connected.load(SeqCst));
}
#[test]
fn ui_stall_returns_input_even_if_network_heartbeats_continue() {
    let pair = Pair::new(true);
    pair.begin();
    pair.a
        .hooks
        .send(Hook::Event(Input::Key {
            vk: 135,
            scan: 0,
            extended: false,
            down: true,
        }))
        .unwrap();
    wait("key before UI stall", || {
        pair.bd
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Input::Key { down: true, .. }))
    });
    let before = pair.bd.releases.load(SeqCst);
    pair.a
        .shared
        .ui_pulse
        .store(livedrop_windows::engine::ticks(), SeqCst);
    pair.a.shared.ui_watchdog.store(true, SeqCst);
    wait("UI stall recovery", || {
        pair.a.shared.mode.load(SeqCst) == LOCAL
            && pair.b.shared.mode.load(SeqCst) == LOCAL
            && pair.bd.releases.load(SeqCst) > before
    });
    assert!(pair.a.shared.connected.load(SeqCst) && pair.b.shared.connected.load(SeqCst));
}
