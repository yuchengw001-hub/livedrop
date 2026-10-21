use base64::{engine::general_purpose::STANDARD, Engine as _};
use livedrop_session_core::{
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
    fail_prime: AtomicBool,
    clip_files: Mutex<Option<Vec<PathBuf>>>,
    native_drag: AtomicBool,
    events: Mutex<Vec<Input>>,
    clip: Mutex<String>,
    sequence: AtomicU64,
    writes: AtomicUsize,
    releases: AtomicUsize,
    busy: AtomicBool,
}
impl Desktop for MemoryDesktop {
    fn prepare_local_drag(&self) -> Result<bool> {
        if self.fail_prime.load(SeqCst) {
            return Ok(false);
        }
        Ok(true)
    }
    fn native_drag_available(&self) -> bool {
        self.native_drag.load(SeqCst)
    }
    fn can_switch_drag(&self) -> bool {
        self.native_drag.load(SeqCst)
    }
    fn cancel_source_drag(&self) -> Result<()> {
        Ok(())
    }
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
        if self.clip_files.lock().unwrap().is_some() {
            return Ok(None);
        }
        Ok(Some(self.clip.lock().unwrap().clone()))
    }
    fn clipboard_set(&self, text: &str) -> Result<()> {
        if self.busy.load(SeqCst) {
            return Err("synthetic clipboard busy".into());
        }
        *self.clip.lock().unwrap() = text.into();
        *self.clip_files.lock().unwrap() = None;
        self.sequence.fetch_add(1, SeqCst);
        self.writes.fetch_add(1, SeqCst);
        Ok(())
    }
    fn clipboard_files_get(&self) -> Result<Option<Vec<PathBuf>>> {
        Ok(self.clip_files.lock().unwrap().clone())
    }
    fn clipboard_files_set(&self, paths: &[PathBuf]) -> Result<()> {
        if self.busy.load(SeqCst) {
            return Err("clipboard busy".into());
        }
        *self.clip_files.lock().unwrap() = Some(paths.to_vec());
        *self.clip.lock().unwrap() = String::new();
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
    sa: Settings,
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
#[test]
fn occupied_listener_reports_system_error_and_recovers_without_repairing() {
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = occupied.local_addr().unwrap();
    let settings = Settings {
        listen: address,
        ..Settings::default()
    };
    let engine = Engine::start(
        Identity::generate().unwrap(),
        settings,
        None,
        Arc::new(MemoryDesktop::default()),
    );
    wait("listener failure classified", || {
        engine
            .shared
            .view
            .lock()
            .unwrap()
            .error
            .starts_with("监听失败：")
    });
    {
        let view = engine.shared.view.lock().unwrap();
        assert!(view.error.contains("系统代码"));
        assert!(!view.error.contains("防火墙"));
        assert!(view.listener.is_none());
    }
    engine.shared.error("拖放诊断必须保留");
    thread::sleep(Duration::from_millis(2200));
    {
        let view = engine.shared.view.lock().unwrap();
        assert_eq!(view.error, "拖放诊断必须保留");
        assert!(view
            .listener_error
            .as_ref()
            .unwrap()
            .starts_with("监听失败："));
    }
    engine.shared.error("");
    drop(occupied);
    wait("listener restored after port released", || {
        engine.shared.view.lock().unwrap().listener == Some(address)
    });
    assert!(engine.shared.view.lock().unwrap().error.is_empty());
}
impl Pair {
    fn new(input_b: bool) -> Self {
        Self::with_connect_mode(input_b, false)
    }
    fn with_connect_mode(input_b: bool, both: bool) -> Self {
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
        if both {
            b.commands.send(Command::Connect).unwrap();
        }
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
            sa,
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
#[test]
fn failed_connection_leaves_retry_available_and_connects_when_peer_starts() {
    let ia = Identity::generate().unwrap();
    let ib = Identity::generate().unwrap();
    let sa = Settings {
        listen: port(),
        ..Settings::default()
    };
    let mut sb = Settings {
        listen: port(),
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
    let a = Engine::start(ia, sa, Some(pb), Arc::new(MemoryDesktop::default()));
    wait("A listening", || {
        a.shared.view.lock().unwrap().status.starts_with("等待")
    });
    a.commands.send(Command::Connect).unwrap();
    wait("TCP failure becomes retryable", || {
        !a.shared.connecting.load(SeqCst)
            && a.shared.view.lock().unwrap().status.starts_with("连接失败")
    });
    assert!(!a.shared.connected.load(SeqCst));
    let failure = a.shared.view.lock().unwrap().error.clone();
    assert!(
        failure.contains("拒绝连接") || failure.contains("连接超时"),
        "{failure}"
    );
    let b = Engine::start(ib, sb, Some(pa), Arc::new(MemoryDesktop::default()));
    wait("B listening", || {
        b.shared.view.lock().unwrap().status.starts_with("等待")
    });
    a.commands.send(Command::Connect).unwrap();
    wait("retry authenticates without pairing again", || {
        a.shared.connected.load(SeqCst) && b.shared.connected.load(SeqCst)
    });
    assert!(!a.shared.connecting.load(SeqCst));
    assert!(!b.shared.connecting.load(SeqCst));
    assert!(a.shared.view.lock().unwrap().error.is_empty());
}
#[test]
fn simultaneous_connect_and_duplicate_connect_keep_one_authenticated_session() {
    for _ in 0..8 {
        let pair = Pair::with_connect_mode(true, true);
        pair.a.commands.send(Command::Connect).unwrap();
        pair.b.commands.send(Command::Connect).unwrap();
        pair.ad
            .clipboard_set("same session after duplicate connect")
            .unwrap();
        wait("simultaneous connection carries data", || {
            *pair.bd.clip.lock().unwrap() == "same session after duplicate connect"
        });
        assert!(pair.a.shared.connected.load(SeqCst) && pair.b.shared.connected.load(SeqCst));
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
        .store(livedrop_session_core::engine::ticks(), SeqCst);
    pair.a.shared.ui_watchdog.store(true, SeqCst);
    wait("UI stall recovery", || {
        pair.a.shared.mode.load(SeqCst) == LOCAL
            && pair.b.shared.mode.load(SeqCst) == LOCAL
            && pair.bd.releases.load(SeqCst) > before
    });
    assert!(pair.a.shared.connected.load(SeqCst) && pair.b.shared.connected.load(SeqCst));
}
fn enable_drag(pair: &Pair) {
    pair.ad.native_drag.store(true, SeqCst);
    pair.bd.native_drag.store(true, SeqCst);
    let mut a = pair.sa.clone();
    a.allow_drag = true;
    let mut b = pair.sb.clone();
    b.allow_drag = true;
    pair.a.commands.send(Command::Settings(a)).unwrap();
    pair.b.commands.send(Command::Settings(b)).unwrap();
    wait("explicit native drag consent", || {
        pair.a.shared.peer_drag.load(SeqCst) && pair.b.shared.peer_drag.load(SeqCst)
    });
}
#[test]
fn authenticated_folder_drag_prepares_real_tree_then_grants_input_and_preserves_source() {
    let pair = Pair::new(true);
    enable_drag(&pair);
    for right in [true, false] {
        let (sender, receiver, receiver_desktop) = if right {
            (&pair.a, &pair.b, &pair.bd)
        } else {
            (&pair.b, &pair.a, &pair.ad)
        };
        let source = pair.root.join(if right {
            "左侧来源"
        } else {
            "右侧来源"
        });
        fs::create_dir_all(source.join("空目录")).unwrap();
        fs::write(source.join("中文.txt"), "你好 drag 🔐").unwrap();
        let id = protocol::random_id().unwrap();
        sender
            .shared
            .drag_phase
            .store(protocol::DRAG_PREPARING, SeqCst);
        sender
            .commands
            .send(Command::DragFiles {
                id: id.clone(),
                paths: vec![source.clone()],
                right,
                fraction: 32768,
            })
            .unwrap();
        wait("metadata native drag job", || {
            !receiver.shared.view.lock().unwrap().native_drags.is_empty()
        });
        assert_eq!(sender.shared.mode.load(SeqCst), protocol::PENDING);
        let job = receiver.shared.view.lock().unwrap().native_drags.remove(0);
        assert_eq!(job.id, id);
        assert!(receiver.shared.remote_drag_down.load(SeqCst));
        let virtual_files = job.virtual_files.as_ref().unwrap();
        assert!(virtual_files
            .entries
            .iter()
            .any(|e| e.directory && e.parts.last().unwrap() == "空目录"));
        receiver
            .commands
            .send(Command::DragPresented(id.clone()))
            .unwrap();
        wait("source only proceeds when native loop presented", || {
            sender.shared.mode.load(SeqCst) == SENDING
        });
        sender
            .hooks
            .send(Hook::Event(Input::Button {
                button: 1,
                down: false,
            }))
            .unwrap();
        wait("native drag reads mouse release", || {
            !receiver.shared.remote_drag_down.load(SeqCst)
        });
        assert!(
            receiver_desktop
                .events
                .lock()
                .unwrap()
                .iter()
                .all(|e| !matches!(e, Input::Button { button: 1, .. })),
            "OLE must not inject a second desktop mouse drag"
        );
        receiver
            .commands
            .send(Command::DragDropped(id.clone()))
            .unwrap();
        wait("verified content available for async target", || {
            virtual_files.is_ready()
        });
        let index = virtual_files
            .entries
            .iter()
            .position(|e| !e.directory)
            .unwrap();
        let verified_file = virtual_files.file(index, false, || true).unwrap();
        assert_eq!(fs::read_to_string(&verified_file).unwrap(), "你好 drag 🔐");
        assert!(verified_file.parent().unwrap().join("空目录").is_dir());
        receiver
            .commands
            .send(Command::DragFinished(id, true))
            .unwrap();
        wait("copy completed without interrupting remote control", || {
            sender.shared.mode.load(SeqCst) == SENDING
                && sender.shared.drag_phase.load(SeqCst) == protocol::DRAG_IDLE
                && sender
                    .shared
                    .view
                    .lock()
                    .unwrap()
                    .drag_status
                    .contains("完成")
        });
        assert_eq!(
            fs::read_to_string(source.join("中文.txt")).unwrap(),
            "你好 drag 🔐"
        );
        assert!(verified_file.exists());
        sender.shared.local();
        wait("both local before reverse direction", || {
            sender.shared.mode.load(SeqCst) == LOCAL && receiver.shared.mode.load(SeqCst) == LOCAL
        });
    }
}
#[test]
fn release_while_waiting_for_drag_grant_is_not_lost() {
    let pair = Pair::new(true);
    enable_drag(&pair);
    let source = pair.root.join("pending-release.txt");
    fs::write(&source, b"release must reach peer").unwrap();
    let id = protocol::random_id().unwrap();
    pair.a.shared.physical_buttons.store(1, SeqCst);
    pair.a
        .shared
        .drag_phase
        .store(protocol::DRAG_PREPARING, SeqCst);
    pair.a
        .commands
        .send(Command::DragFiles {
            id: id.clone(),
            paths: vec![source],
            right: true,
            fraction: 32768,
        })
        .unwrap();
    wait("pending native drag before grant", || {
        !pair.b.shared.view.lock().unwrap().native_drags.is_empty()
    });
    assert_eq!(pair.a.shared.mode.load(SeqCst), protocol::PENDING);
    assert!(pair.b.shared.remote_drag_down.load(SeqCst));
    // PENDING mouse-hook updates physical state but emits no Hook::Event.
    pair.a.shared.physical_buttons.store(0, SeqCst);
    pair.b.commands.send(Command::DragPresented(id)).unwrap();
    wait("grant received after physical release", || {
        pair.a.shared.mode.load(SeqCst) == SENDING
    });
    wait("native peer receives previously lost button-up", || {
        !pair.b.shared.remote_drag_down.load(SeqCst)
    });
    assert!(
        pair.bd
            .events
            .lock()
            .unwrap()
            .iter()
            .all(|e| !matches!(e, Input::Button { button: 1, .. })),
        "late native release must not become an unmatched desktop click"
    );
}
#[test]
fn returning_mouse_immediately_after_drop_keeps_both_direction_copies_alive() {
    exercise_return_before_drop_ack(true, false);
}
#[test]
fn delayed_drop_ack_keeps_local_control_until_explicit_cancel() {
    exercise_return_before_drop_ack(false, false);
}
#[test]
fn emergency_return_cancels_unacknowledged_drop_and_restores_switching() {
    exercise_return_before_drop_ack(false, true);
}
fn exercise_return_before_drop_ack(confirm: bool, emergency: bool) {
    for reverse in if confirm {
        &[false, true][..]
    } else {
        &[false][..]
    } {
        let pair = Pair::new(true);
        enable_drag(&pair);
        let (sender, receiver) = if *reverse {
            (&pair.b, &pair.a)
        } else {
            (&pair.a, &pair.b)
        };
        let source = pair.root.join("return-during-copy");
        fs::create_dir_all(source.join("empty")).unwrap();
        fs::write(source.join("file.txt"), b"copy must outlive mouse return").unwrap();
        let id = protocol::random_id().unwrap();
        sender
            .shared
            .drag_phase
            .store(protocol::DRAG_PREPARING, SeqCst);
        sender
            .commands
            .send(Command::DragFiles {
                id: id.clone(),
                paths: vec![source.clone()],
                right: !*reverse,
                fraction: 32768,
            })
            .unwrap();
        wait("native metadata before return", || {
            !receiver.shared.view.lock().unwrap().native_drags.is_empty()
        });
        let job = receiver.shared.view.lock().unwrap().native_drags.remove(0);
        let files = job.virtual_files.unwrap();
        receiver
            .commands
            .send(Command::DragPresented(id.clone()))
            .unwrap();
        wait("forward drag input granted", || {
            sender.shared.mode.load(SeqCst) == SENDING
        });
        sender.shared.physical_buttons.store(0, SeqCst);
        sender
            .hooks
            .send(Hook::Event(Input::Button {
                button: 1,
                down: false,
            }))
            .unwrap();
        sender.hooks.send(Hook::Return).unwrap();
        wait("pointer local before target drop ack", || {
            sender.shared.mode.load(SeqCst) == LOCAL
        });
        wait("release reaches target before lease retirement", || {
            !receiver.shared.remote_drag_down.load(SeqCst)
        });
        assert!(sender.shared.connected.load(SeqCst));
        thread::sleep(Duration::from_millis(2200));
        assert_eq!(sender.shared.mode.load(SeqCst), LOCAL);
        assert_eq!(receiver.shared.mode.load(SeqCst), RECEIVING);
        assert!(sender.shared.connected.load(SeqCst));
        if confirm {
            assert_eq!(
                receiver.shared.mode.load(SeqCst),
                RECEIVING,
                "native target must survive until drop ack"
            );
            receiver
                .commands
                .send(Command::DragDropped(id.clone()))
                .unwrap();
            wait("lease retires after native target accepts drop", || {
                receiver.shared.mode.load(SeqCst) == LOCAL
            });
            wait("copy keeps preparing after pointer returned", || {
                files.is_ready()
            });
            let index = files.entries.iter().position(|e| !e.directory).unwrap();
            assert_eq!(
                fs::read(files.file(index, false, || true).unwrap()).unwrap(),
                b"copy must outlive mouse return"
            );
            // Content is ready but Explorer has not called EndOperation yet.
            // Ordinary clicks must work during the background copy, not only
            // after DragFinished removes drag_in.
            let desktop = if *reverse { &pair.ad } else { &pair.bd };
            desktop.events.lock().unwrap().clear();
            sender
                .hooks
                .send(Hook::Begin {
                    right: !*reverse,
                    fraction: 32768,
                })
                .unwrap();
            wait("control during background copy", || {
                sender.shared.mode.load(SeqCst) == SENDING
            });
            for down in [true, false] {
                sender
                    .hooks
                    .send(Hook::Event(Input::Button { button: 1, down }))
                    .unwrap();
            }
            wait("clicks during background copy", || {
                desktop
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|e| matches!(e, Input::Button { button: 1, .. }))
                    .count()
                    == 2
            });
            sender.shared.local();
            wait("return during background copy", || {
                receiver.shared.mode.load(SeqCst) == LOCAL
            });
            receiver
                .commands
                .send(Command::DragFinished(id.clone(), true))
                .unwrap();
            wait("copy confirms after input handoff", || {
                sender
                    .shared
                    .view
                    .lock()
                    .unwrap()
                    .transfers
                    .iter()
                    .any(|t| t.id == id && t.state.contains("目标复制成功"))
            });
            assert!(source.join("file.txt").is_file());
        } else {
            if emergency {
                sender.shared.local();
            } else {
                let mut disabled = if *reverse {
                    pair.sb.clone()
                } else {
                    pair.sa.clone()
                };
                disabled.allow_drag = false;
                sender.commands.send(Command::Settings(disabled)).unwrap();
            }
            wait(
                "explicit return or drag revoke releases native peer",
                || receiver.shared.mode.load(SeqCst) == LOCAL,
            );
            assert!(!files.is_ready(), "cancelled drop must not report success");
        }
        assert!(sender.shared.connected.load(SeqCst) && receiver.shared.connected.load(SeqCst));
        assert_eq!(sender.shared.mode.load(SeqCst), LOCAL);
        let receiving_desktop = if *reverse { &pair.ad } else { &pair.bd };
        sender
            .hooks
            .send(Hook::Begin {
                right: !*reverse,
                fraction: 32768,
            })
            .unwrap();
        wait("ordinary control still starts after native drag", || {
            sender.shared.mode.load(SeqCst) == SENDING
                && receiver.shared.mode.load(SeqCst) == RECEIVING
        });
        for event in [
            Input::Button {
                button: 1,
                down: true,
            },
            Input::Button {
                button: 1,
                down: false,
            },
            Input::Key {
                vk: 65,
                scan: 30,
                extended: false,
                down: true,
            },
        ] {
            sender.hooks.send(Hook::Event(event)).unwrap();
        }
        wait(
            "ordinary click and keyboard still arrive after native drag",
            || {
                let events = receiving_desktop.events.lock().unwrap();
                events.iter().any(|event| {
                    matches!(
                        event,
                        Input::Button {
                            button: 1,
                            down: true
                        }
                    )
                }) && events.iter().any(|event| {
                    matches!(
                        event,
                        Input::Button {
                            button: 1,
                            down: false
                        }
                    )
                }) && events.iter().any(|event| {
                    matches!(
                        event,
                        Input::Key {
                            vk: 65,
                            down: true,
                            ..
                        }
                    )
                })
            },
        );
        sender.shared.local();
        wait("ordinary control returns after native drag", || {
            sender.shared.mode.load(SeqCst) == LOCAL && receiver.shared.mode.load(SeqCst) == LOCAL
        });
    }
}
#[test]
fn file_clipboard_both_directions_verifies_folders_and_does_not_loop() {
    let pair = Pair::new(true);
    let mut sa = pair.sa.clone();
    sa.file_clipboard = true;
    let mut sb = pair.sb.clone();
    sb.file_clipboard = true;
    pair.a.commands.send(Command::Settings(sa)).unwrap();
    pair.b.commands.send(Command::Settings(sb)).unwrap();
    wait("file clipboard consent both ways", || {
        pair.a.shared.peer_file_clipboard.load(SeqCst)
            && pair.b.shared.peer_file_clipboard.load(SeqCst)
    });
    for reverse in [false, true] {
        let (src, dst, engine) = if reverse {
            (&pair.bd, &pair.ad, &pair.a)
        } else {
            (&pair.ad, &pair.bd, &pair.b)
        };
        let root = pair.root.join(if reverse {
            "clipboard-B"
        } else {
            "clipboard-A"
        });
        fs::create_dir_all(root.join("empty")).unwrap();
        fs::write(root.join("中文.txt"), "copy 🔐").unwrap();
        src.clipboard_files_set(std::slice::from_ref(&root))
            .unwrap();
        wait("verified file clipboard ready for paste", || {
            engine
                .shared
                .view
                .lock()
                .unwrap()
                .transfers
                .iter()
                .any(|t| t.receiving && t.state.contains("已就绪"))
        });
        let paths = dst.clipboard_files_get().unwrap().unwrap();
        assert_eq!(
            fs::read_to_string(paths[0].join("中文.txt")).unwrap(),
            "copy 🔐"
        );
        assert!(paths[0].join("empty").is_dir());
        assert!(root.join("中文.txt").exists());
        let writes = src.writes.load(SeqCst) + dst.writes.load(SeqCst);
        thread::sleep(Duration::from_millis(500));
        assert_eq!(writes, src.writes.load(SeqCst) + dst.writes.load(SeqCst));
    }
}
#[test]
fn file_clipboard_opt_in_and_new_local_content_are_respected() {
    let pair = Pair::new(true);
    let path = pair.root.join("copy.txt");
    fs::write(&path, b"original").unwrap();
    pair.ad
        .clipboard_files_set(std::slice::from_ref(&path))
        .unwrap();
    thread::sleep(Duration::from_millis(450));
    assert!(pair.bd.clipboard_files_get().unwrap().is_none());
    let mut sa = pair.sa.clone();
    sa.file_clipboard = true;
    let mut sb = pair.sb.clone();
    sb.file_clipboard = true;
    pair.a.commands.send(Command::Settings(sa.clone())).unwrap();
    pair.b.commands.send(Command::Settings(sb)).unwrap();
    wait("file clip consent", || {
        pair.a.shared.peer_file_clipboard.load(SeqCst)
            && pair.b.shared.peer_file_clipboard.load(SeqCst)
    });
    pair.bd.busy.store(true, SeqCst);
    pair.ad
        .clipboard_files_set(std::slice::from_ref(&path))
        .unwrap();
    wait("receiver downloaded copy", || {
        pair.b
            .shared
            .view
            .lock()
            .unwrap()
            .transfers
            .iter()
            .any(|t| t.receiving && t.progress == t.size && t.size > 0)
    });
    // A fresh local copy made during reception wins, even while the system
    // clipboard was busy when LiveDrop attempted to publish verified files.
    *pair.bd.clip.lock().unwrap() = "new private text".into();
    pair.bd.sequence.fetch_add(1, SeqCst);
    pair.bd.busy.store(false, SeqCst);
    wait("new clipboard preserved", || {
        pair.b
            .shared
            .view
            .lock()
            .unwrap()
            .transfers
            .iter()
            .any(|t| t.state.contains("保留新内容"))
    });
    assert!(pair.bd.clipboard_files_get().unwrap().is_none());
    assert_eq!(&*pair.bd.clip.lock().unwrap(), "new private text");
    sa.file_clipboard = false;
    pair.a.commands.send(Command::Settings(sa)).unwrap();
    wait("file clip revoked", || {
        !pair.b.shared.peer_file_clipboard.load(SeqCst)
    });
    pair.ad
        .clipboard_files_set(std::slice::from_ref(&path))
        .unwrap();
    thread::sleep(Duration::from_millis(450));
    assert!(pair.bd.clipboard_files_get().unwrap().is_none());
}
#[test]
fn cancelling_file_clipboard_before_publication_does_not_replace_clipboard() {
    let pair = Pair::new(true);
    let mut sa = pair.sa.clone();
    sa.file_clipboard = true;
    let mut sb = pair.sb.clone();
    sb.file_clipboard = true;
    pair.a.commands.send(Command::Settings(sa)).unwrap();
    pair.b.commands.send(Command::Settings(sb)).unwrap();
    wait("file consent before cancel", || {
        pair.a.shared.peer_file_clipboard.load(SeqCst)
            && pair.b.shared.peer_file_clipboard.load(SeqCst)
    });
    let path = pair.root.join("cancel-copy.txt");
    fs::write(&path, b"source kept").unwrap();
    pair.bd.busy.store(true, SeqCst);
    pair.ad
        .clipboard_files_set(std::slice::from_ref(&path))
        .unwrap();
    wait("file received but clipboard busy", || {
        pair.b
            .shared
            .view
            .lock()
            .unwrap()
            .transfers
            .iter()
            .any(|t| t.receiving && t.progress == t.size && t.size > 0)
    });
    let id = pair
        .b
        .shared
        .view
        .lock()
        .unwrap()
        .transfers
        .iter()
        .find(|t| t.receiving)
        .unwrap()
        .id
        .clone();
    pair.b.commands.send(Command::Cancel(id.clone())).unwrap();
    wait("file clipboard cancelled", || {
        pair.b
            .shared
            .view
            .lock()
            .unwrap()
            .transfers
            .iter()
            .any(|t| t.id == id && t.state.contains("已取消"))
    });
    pair.bd.busy.store(false, SeqCst);
    thread::sleep(Duration::from_millis(450));
    assert!(pair.bd.clipboard_files_get().unwrap().is_none());
    assert_eq!(fs::read(&path).unwrap(), b"source kept");
    assert!(pair.a.shared.connected.load(SeqCst) && pair.b.shared.connected.load(SeqCst));
}
#[test]
fn return_handoff_released_before_priming_does_not_queue_native_drag() {
    let pair = Pair::new(true);
    enable_drag(&pair);
    pair.begin();
    pair.ad.fail_prime.store(true, SeqCst);
    pair.a.shared.physical_buttons.store(1, SeqCst);
    pair.a
        .hooks
        .send(Hook::Event(Input::Button {
            button: 1,
            down: true,
        }))
        .unwrap();
    wait("remote held down", || {
        pair.b.shared.remote_drag_down.load(SeqCst)
    });
    let path = pair.root.join("early-release.txt");
    fs::write(&path, b"keep").unwrap();
    pair.b
        .shared
        .drag_phase
        .store(protocol::DRAG_PREPARING, SeqCst);
    pair.b
        .commands
        .send(Command::DragFiles {
            id: protocol::random_id().unwrap(),
            paths: vec![path.clone()],
            right: false,
            fraction: 100,
        })
        .unwrap();
    wait("early released return safely cancelled", || {
        pair.a.shared.mode.load(SeqCst) == LOCAL
            && pair.b.shared.mode.load(SeqCst) == LOCAL
            && pair.a.shared.drag_phase.load(SeqCst) == protocol::DRAG_IDLE
    });
    assert!(pair.a.shared.view.lock().unwrap().native_drags.is_empty());
    assert_eq!(fs::read(path).unwrap(), b"keep");
    assert!(pair.a.shared.connected.load(SeqCst) && pair.b.shared.connected.load(SeqCst));
}
#[test]
fn controlled_peer_folder_returns_to_physical_mouse_without_reversing_input_lease() {
    let pair = Pair::new(true);
    enable_drag(&pair);
    for reverse in [false, true] {
        let (controller, source, desktop) = if reverse {
            (&pair.b, &pair.a, &pair.ad)
        } else {
            (&pair.a, &pair.b, &pair.bd)
        };
        let controller_desktop = if reverse { &pair.bd } else { &pair.ad };
        let down_before = controller_desktop
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Input::Button {
                        button: 1,
                        down: true
                    }
                )
            })
            .count();
        controller
            .hooks
            .send(Hook::Begin {
                right: !reverse,
                fraction: 30000,
            })
            .unwrap();
        wait("remote control before pulling folder", || {
            controller.shared.mode.load(SeqCst) == SENDING
                && source.shared.mode.load(SeqCst) == RECEIVING
        });
        controller.shared.physical_buttons.store(1, SeqCst);
        controller
            .hooks
            .send(Hook::Event(Input::Button {
                button: 1,
                down: true,
            }))
            .unwrap();
        wait(
            "authenticated held button available on controlled peer",
            || source.shared.remote_drag_down.load(SeqCst),
        );
        let folder = pair
            .root
            .join(if reverse { "A-return" } else { "B-return" });
        fs::create_dir_all(folder.join("empty")).unwrap();
        fs::write(folder.join("data.txt"), b"remote folder original retained").unwrap();
        let id = protocol::random_id().unwrap();
        source
            .shared
            .drag_phase
            .store(protocol::DRAG_PREPARING, SeqCst);
        source
            .commands
            .send(Command::DragFiles {
                id: id.clone(),
                paths: vec![folder.clone()],
                right: reverse,
                fraction: 30000,
            })
            .unwrap();
        wait("return drag job on physical mouse computer", || {
            !controller
                .shared
                .view
                .lock()
                .unwrap()
                .native_drags
                .is_empty()
        });
        let job = controller
            .shared
            .view
            .lock()
            .unwrap()
            .native_drags
            .remove(0);
        assert!(job.local_pointer);
        let down_after = controller_desktop
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Input::Button {
                        button: 1,
                        down: true
                    }
                )
            })
            .count();
        assert_eq!(
            down_after, down_before,
            "return handoff must not press the desktop before native capture"
        );
        assert_eq!(controller.shared.mode.load(SeqCst), LOCAL);
        assert_eq!(source.shared.mode.load(SeqCst), LOCAL);
        assert!(!source.shared.remote_drag_down.load(SeqCst));
        let files = job.virtual_files.unwrap();
        controller
            .commands
            .send(Command::DragPresented(id.clone()))
            .unwrap();
        // Late input from the retired control lease must no longer be injected.
        let events = desktop.events.lock().unwrap().len();
        controller
            .hooks
            .send(Hook::Event(Input::Key {
                vk: 65,
                scan: 0,
                extended: false,
                down: true,
            }))
            .unwrap();
        controller.shared.physical_buttons.store(0, SeqCst);
        controller
            .commands
            .send(Command::DragDropped(id.clone()))
            .unwrap();
        wait("returned folder verified content", || files.is_ready());
        let index = files.entries.iter().position(|e| !e.directory).unwrap();
        assert_eq!(
            fs::read(files.file(index, false, || true).unwrap()).unwrap(),
            b"remote folder original retained"
        );
        controller
            .commands
            .send(Command::DragFinished(id, true))
            .unwrap();
        wait("return transfer complete", || {
            source
                .shared
                .view
                .lock()
                .unwrap()
                .drag_status
                .contains("完成")
        });
        assert_eq!(desktop.events.lock().unwrap().len(), events);
        assert_eq!(
            fs::read(folder.join("data.txt")).unwrap(),
            b"remote folder original retained"
        );
        assert!(pair.a.shared.connected.load(SeqCst) && pair.b.shared.connected.load(SeqCst));
    }
}
#[test]
fn disconnect_during_remote_folder_return_cancels_virtual_drop_and_keeps_source() {
    let pair = Pair::new(true);
    enable_drag(&pair);
    pair.begin();
    pair.a.shared.physical_buttons.store(1, SeqCst);
    pair.a
        .hooks
        .send(Hook::Event(Input::Button {
            button: 1,
            down: true,
        }))
        .unwrap();
    wait("held remote button", || {
        pair.b.shared.remote_drag_down.load(SeqCst)
    });
    let folder = pair.root.join("cancel-return");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("original"), vec![1u8; 1024 * 1024]).unwrap();
    pair.b
        .shared
        .drag_phase
        .store(protocol::DRAG_PREPARING, SeqCst);
    pair.b
        .commands
        .send(Command::DragFiles {
            id: protocol::random_id().unwrap(),
            paths: vec![folder.clone()],
            right: false,
            fraction: 100,
        })
        .unwrap();
    wait("local return native job", || {
        !pair.a.shared.view.lock().unwrap().native_drags.is_empty()
    });
    let job = pair.a.shared.view.lock().unwrap().native_drags.remove(0);
    pair.a.commands.send(Command::Disconnect).unwrap();
    wait("return disconnect restores both", || {
        !pair.a.shared.connected.load(SeqCst) && !pair.b.shared.connected.load(SeqCst)
    });
    assert_eq!(pair.a.shared.mode.load(SeqCst), LOCAL);
    assert_eq!(pair.b.shared.mode.load(SeqCst), LOCAL);
    let files = job.virtual_files.unwrap();
    let index = files.entries.iter().position(|e| !e.directory).unwrap();
    assert!(files.file(index, false, || true).is_err());
    assert_eq!(
        fs::metadata(folder.join("original")).unwrap().len(),
        1024 * 1024
    );
}
#[test]
fn native_drag_needs_explicit_consent_and_cancel_does_not_create_a_drop() {
    let pair = Pair::new(true);
    let path = pair.root.join("cancel.txt");
    fs::write(&path, b"keep source").unwrap();
    pair.a
        .shared
        .drag_phase
        .store(protocol::DRAG_PREPARING, SeqCst);
    pair.a
        .commands
        .send(Command::DragFiles {
            id: protocol::random_id().unwrap(),
            paths: vec![path.clone()],
            right: true,
            fraction: 100,
        })
        .unwrap();
    wait("unconsented drag rejected", || {
        pair.a
            .shared
            .view
            .lock()
            .unwrap()
            .drag_status
            .contains("未开始")
    });
    assert!(pair.b.shared.view.lock().unwrap().native_drags.is_empty());
    enable_drag(&pair);
    pair.a
        .shared
        .drag_phase
        .store(protocol::DRAG_PREPARING, SeqCst);
    pair.a.shared.drag_cancel.store(true, SeqCst);
    pair.a
        .commands
        .send(Command::DragFiles {
            id: protocol::random_id().unwrap(),
            paths: vec![path.clone()],
            right: true,
            fraction: 100,
        })
        .unwrap();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(pair.a.shared.drag_phase.load(SeqCst), protocol::DRAG_IDLE);
    assert!(pair.b.shared.view.lock().unwrap().native_drags.is_empty());
    assert_eq!(fs::read(path).unwrap(), b"keep source");
}
#[test]
fn fast_mouse_updates_keep_click_and_keyboard_order_and_report_rtt() {
    let pair = Pair::new(true);
    pair.begin();
    for x in 1..500 {
        pair.a
            .hooks
            .send(Hook::Event(Input::Move { x, y: 100 }))
            .unwrap();
    }
    pair.a
        .hooks
        .send(Hook::Event(Input::Button {
            button: 1,
            down: true,
        }))
        .unwrap();
    pair.a
        .hooks
        .send(Hook::Event(Input::Button {
            button: 1,
            down: false,
        }))
        .unwrap();
    for x in 500..1000 {
        pair.a
            .hooks
            .send(Hook::Event(Input::Move { x, y: 200 }))
            .unwrap();
    }
    for down in [true, false] {
        pair.a
            .hooks
            .send(Hook::Event(Input::Key {
                vk: 65,
                scan: 30,
                extended: false,
                down,
            }))
            .unwrap();
    }
    wait("key release after latest cursor position", || {
        pair.bd.events.lock().unwrap().iter().any(|e| {
            matches!(
                e,
                Input::Key {
                    vk: 65,
                    down: false,
                    ..
                }
            )
        })
    });
    let events = pair.bd.events.lock().unwrap();
    let click = events
        .iter()
        .position(|e| {
            matches!(
                e,
                Input::Button {
                    button: 1,
                    down: true
                }
            )
        })
        .unwrap();
    assert!(matches!(events[click - 1], Input::Move { x: 499, y: 100 }));
    let key = events
        .iter()
        .position(|e| {
            matches!(
                e,
                Input::Key {
                    vk: 65,
                    down: true,
                    ..
                }
            )
        })
        .unwrap();
    assert!(matches!(events[key - 1], Input::Move { x: 999, y: 200 }));
    drop(events);
    wait("actual encrypted session round trip measured", || {
        pair.a.shared.view.lock().unwrap().network_rtt_ms.is_some()
    });
}

#[test]
#[ignore = "Local loopback timing measurement, not physical two-PC latency acceptance"]
fn local_latency_measurement() {
    let pair = Pair::new(true);
    fn until(mut condition: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(2);
        while !condition() {
            assert!(Instant::now() < end, "latency measurement timed out");
            thread::sleep(Duration::from_micros(100));
        }
    }
    let mut control = Vec::new();
    let mut movement = Vec::new();
    for i in 0..50 {
        let start = Instant::now();
        pair.a
            .hooks
            .send(Hook::Begin {
                right: true,
                fraction: 32768,
            })
            .unwrap();
        until(|| pair.a.shared.mode.load(SeqCst) == SENDING);
        control.push(start.elapsed().as_secs_f64() * 1000.0);
        let start = Instant::now();
        pair.a
            .hooks
            .send(Hook::Event(Input::Move { x: 100 + i, y: 400 }))
            .unwrap();
        until(|| {
            pair.bd
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, Input::Move { x, y: 400 } if *x == 100 + i))
        });
        movement.push(start.elapsed().as_secs_f64() * 1000.0);
        pair.a.shared.local();
        until(|| pair.b.shared.mode.load(SeqCst) == LOCAL);
    }
    for (label, mut samples) in [
        ("control grant", control),
        ("mouse event delivery", movement),
    ] {
        samples.sort_by(f64::total_cmp);
        println!("LOCAL LOOPBACK ONLY {label}: n=50 p50={:.3}ms p95={:.3}ms max={:.3}ms; excludes physical hook, LAN and display", samples[25], samples[47], samples[49]);
    }
    let mut sleeps = Vec::new();
    for _ in 0..50 {
        let start = Instant::now();
        thread::sleep(Duration::from_millis(1));
        sleeps.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    sleeps.sort_by(f64::total_cmp);
    println!(
        "LOCAL scheduler sleep(1ms): p50={:.3}ms p95={:.3}ms; no global timer settings changed",
        sleeps[25], sleeps[47]
    );
}
