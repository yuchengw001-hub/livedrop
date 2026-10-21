use crate::{
    files::{self, Incoming, Outgoing},
    link::{Identity, Link, Peer},
    protocol::{self, Input, Message, Offer, Screen, LOCAL, PENDING, RECEIVING, SENDING},
    Result,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Seek, SeekFrom},
    net::{SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicU8, Ordering::*},
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

pub fn ticks() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}
pub trait Desktop: Send + Sync + 'static {
    // Eligibility only. Never press the desktop before OLE has captured input.
    fn prepare_local_drag(&self) -> Result<bool> {
        Ok(true)
    }
    fn begin_local_drag(&self) -> Result<()> {
        self.inject(&Input::Button {
            button: 1,
            down: true,
        })
    }
    fn end_local_drag(&self) -> Result<()> {
        self.inject(&Input::Button {
            button: 1,
            down: false,
        })
    }
    fn notify_drag(&self) {}
    fn native_drag_available(&self) -> bool {
        false
    }
    fn can_switch_drag(&self) -> bool {
        false
    }
    fn cancel_source_drag(&self) -> Result<()> {
        Err("native drag unavailable".into())
    }
    fn can_switch(&self) -> bool {
        true
    }
    fn screen(&self) -> Screen;
    fn cursor(&self) -> (i32, i32);
    fn warp(&self, x: i32, y: i32) -> Result<()>;
    fn inject(&self, event: &Input) -> Result<()>;
    fn release_all(&self);
    fn clipboard_sequence(&self) -> u64;
    fn clipboard_get(&self) -> Result<Option<String>>;
    fn clipboard_set(&self, text: &str) -> Result<()>;
    fn clipboard_files_get(&self) -> Result<Option<Vec<PathBuf>>> {
        Ok(None)
    }
    fn clipboard_files_set(&self, _: &[PathBuf]) -> Result<()> {
        Err("file clipboard unavailable".into())
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub name: String,
    pub listen: SocketAddr,
    pub receive_dir: PathBuf,
    pub peer_right: bool,
    pub allow_input: bool,
    pub clipboard: u8,
    pub auto_accept: bool,
    pub edge_delay_ms: u64,
    #[serde(default)]
    pub edge_response_version: u8,
    pub allow_drag: bool,
    pub file_clipboard: bool,
}
impl Default for Settings {
    fn default() -> Self {
        #[cfg(windows)]
        let (name_variable, home_variable, fallback_name) =
            ("COMPUTERNAME", "USERPROFILE", "Windows");
        #[cfg(not(windows))]
        let (name_variable, home_variable, fallback_name) = ("HOSTNAME", "HOME", "Mac");
        Self {
            name: std::env::var(name_variable).unwrap_or_else(|_| fallback_name.into()),
            listen: "127.0.0.1:45871".parse().unwrap(),
            receive_dir: std::env::var_os(home_variable)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Downloads/LiveDrop"),
            peer_right: true,
            allow_input: false,
            clipboard: 4,
            auto_accept: false,
            edge_delay_ms: 0,
            edge_response_version: 1,
            allow_drag: false,
            file_clipboard: false,
        }
    }
}
#[derive(Clone)]
pub struct Transfer {
    pub id: String,
    pub name: String,
    pub receiving: bool,
    pub size: u64,
    pub progress: u64,
    pub state: String,
    pub started: Instant,
}
pub struct View {
    pub status: String,
    pub error: String,
    pub peer: String,
    pub transfers: Vec<Transfer>,
    pub offers: Vec<Offer>,
    pub listener: Option<SocketAddr>,
    pub listener_error: Option<String>,
    pub drag_status: String,
    pub native_drags: Vec<NativeDrag>,
    pub network_rtt_ms: Option<u64>,
}
pub struct NativeDrag {
    pub id: String,
    pub local_pointer: bool,
    pub paths: Vec<PathBuf>,
    pub virtual_files: Option<Arc<crate::virtual_files::VirtualFiles>>,
}
pub struct Shared {
    local_requested: AtomicBool,
    pub native_drag_running: AtomicBool,
    pub peer_file_clipboard: AtomicBool,
    pub connected: AtomicBool,
    pub connecting: AtomicBool,
    pub allow_drag: AtomicBool,
    pub peer_drag: AtomicBool,
    pub drag_phase: AtomicU8,
    pub drag_phase_started: AtomicU64,
    drag_transaction: Mutex<Option<String>>,
    pub drag_cancel: AtomicBool,
    pub drag_cancel_reason: AtomicU8,
    pub remote_drag_down: AtomicBool,
    pub allow_input: AtomicBool,
    pub locked: AtomicBool,
    pub mode: AtomicU8,
    pub cut: AtomicBool,
    pub peer_right: AtomicBool,
    pub cooldown: AtomicU64,
    pub edge_delay: AtomicU64,
    pub remote_x: AtomicI32,
    pub remote_y: AtomicI32,
    pub remote_w: AtomicI32,
    pub remote_h: AtomicI32,
    pub physical_keys: [AtomicU64; 4],
    pub physical_buttons: AtomicU8,
    pub ui_watchdog: AtomicBool,
    pub ui_pulse: AtomicU64,
    pub anchor_x: AtomicI32,
    pub anchor_y: AtomicI32,
    pub view: Mutex<View>,
}
impl Shared {
    pub fn new(settings: &Settings) -> Self {
        Self {
            local_requested: AtomicBool::new(false),
            native_drag_running: AtomicBool::new(false),
            peer_file_clipboard: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            connecting: AtomicBool::new(false),
            allow_drag: AtomicBool::new(settings.allow_drag),
            peer_drag: AtomicBool::new(false),
            drag_phase: AtomicU8::new(protocol::DRAG_IDLE),
            drag_phase_started: AtomicU64::new(0),
            drag_transaction: Mutex::new(None),
            drag_cancel: AtomicBool::new(false),
            drag_cancel_reason: AtomicU8::new(0),
            remote_drag_down: AtomicBool::new(false),
            allow_input: AtomicBool::new(settings.allow_input),
            locked: AtomicBool::new(false),
            mode: AtomicU8::new(LOCAL),
            cut: AtomicBool::new(false),
            peer_right: AtomicBool::new(settings.peer_right),
            cooldown: AtomicU64::new(0),
            edge_delay: AtomicU64::new(settings.edge_delay_ms),
            remote_x: AtomicI32::new(0),
            remote_y: AtomicI32::new(0),
            remote_w: AtomicI32::new(1),
            remote_h: AtomicI32::new(1),
            physical_keys: std::array::from_fn(|_| AtomicU64::new(0)),
            physical_buttons: AtomicU8::new(0),
            ui_watchdog: AtomicBool::new(false),
            ui_pulse: AtomicU64::new(ticks()),
            anchor_x: AtomicI32::new(0),
            anchor_y: AtomicI32::new(0),
            view: Mutex::new(View {
                status: "未连接".into(),
                error: String::new(),
                peer: String::new(),
                transfers: Vec::new(),
                offers: Vec::new(),
                listener: None,
                listener_error: None,
                drag_status: String::new(),
                native_drags: Vec::new(),
                network_rtt_ms: None,
            }),
        }
    }
    pub fn local(&self) {
        // A pending drop can already be LOCAL/IDLE while its control lease is
        // still retained. Preserve the explicit request for the session worker.
        self.local_requested.store(true, SeqCst);
        self.remote_drag_down.store(false, SeqCst);
        if self.drag_phase.load(SeqCst) != protocol::DRAG_IDLE {
            self.drag_cancel.store(true, SeqCst);
        }
        self.mode.store(LOCAL, SeqCst);
        self.cooldown.store(ticks() + 120, Relaxed);
    }
    pub fn set_drag_phase(&self, phase: u8) {
        self.drag_phase_started.store(
            if phase == protocol::DRAG_IDLE {
                0
            } else {
                ticks().max(1)
            },
            SeqCst,
        );
        self.drag_phase.store(phase, SeqCst);
    }
    fn clear_drag_transaction(&self, id: &str) {
        let mut active = self.drag_transaction.lock().unwrap();
        if active.as_deref() == Some(id) {
            *active = None;
        }
    }
    pub fn drag_transaction_alive(&self, id: &str) -> bool {
        self.drag_transaction.lock().unwrap().as_deref() == Some(id)
    }
    pub fn status(&self, text: &str) {
        self.view.lock().unwrap().status = text.into();
    }
    pub fn error(&self, text: &str) {
        self.view.lock().unwrap().error = text.into();
    }
    fn transfer(&self, offer: &Offer, receiving: bool) {
        let mut v = self.view.lock().unwrap();
        if v.transfers.len() >= 100 {
            v.transfers.remove(0);
        }
        v.transfers.push(Transfer {
            id: offer.id.clone(),
            name: offer.name.clone(),
            receiving,
            size: offer.size,
            progress: 0,
            state: "等待确认".into(),
            started: Instant::now(),
        });
    }
    fn progress(&self, id: &str, offset: u64, state: &str) {
        if let Some(t) = self
            .view
            .lock()
            .unwrap()
            .transfers
            .iter_mut()
            .find(|t| t.id == id)
        {
            t.progress = offset;
            t.state = state.into();
        }
    }
}
pub enum Command {
    DragFiles {
        id: String,
        paths: Vec<PathBuf>,
        right: bool,
        fraction: u16,
    },
    DragPresented(String),
    DragDropped(String),
    DragFinished(String, bool),
    Pair(Peer),
    Forget,
    Connect,
    Disconnect,
    Settings(Settings),
    Files(Vec<PathBuf>),
    Accept(String, bool),
    Cancel(String),
    Clipboard,
    Quit,
}
#[derive(Clone, Debug)]
pub enum Hook {
    Begin { right: bool, fraction: u16 },
    Event(Input),
    Return,
}
pub struct Engine {
    pub shared: Arc<Shared>,
    pub commands: SyncSender<Command>,
    pub hooks: SyncSender<Hook>,
    join: Option<thread::JoinHandle<()>>,
}
impl Engine {
    pub fn start(
        identity: Identity,
        settings: Settings,
        peer: Option<Peer>,
        desktop: Arc<dyn Desktop>,
    ) -> Self {
        let shared = Arc::new(Shared::new(&settings));
        let (tx, rx) = mpsc::sync_channel(256);
        let (hooktx, hookrx) = mpsc::sync_channel(2048);
        let s = shared.clone();
        let join = thread::spawn(move || worker(identity, settings, peer, desktop, s, rx, hookrx));
        Self {
            shared,
            commands: tx,
            hooks: hooktx,
            join: Some(join),
        }
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.shared.cut.store(true, SeqCst);
        let _ = self.commands.send(Command::Quit);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
struct Guard {
    shared: Arc<Shared>,
    desktop: Arc<dyn Desktop>,
}
impl Drop for Guard {
    fn drop(&mut self) {
        self.shared.connected.store(false, SeqCst);
        self.shared.connecting.store(false, SeqCst);
        self.shared.peer_drag.store(false, SeqCst);
        self.shared.peer_file_clipboard.store(false, SeqCst);
        self.shared.set_drag_phase(protocol::DRAG_IDLE);
        *self.shared.drag_transaction.lock().unwrap() = None;
        self.shared.local();
        self.desktop.release_all();
        let mut view = self.shared.view.lock().unwrap();
        view.offers.clear();
        view.native_drags.clear();
        view.network_rtt_ms = None;
        for file in &mut view.transfers {
            if !file.state.starts_with("完成")
                && !file.state.starts_with("已")
                && !file.state.contains("失败")
            {
                file.state = "连接中断；重新发送可续传".into();
            }
        }
    }
}
enum Task {
    ClipboardUnpacked(String, Result<Vec<PathBuf>>),
    DragAnnounced(String, Result<Vec<crate::bundle::Description>>),
    DragPacked(String, Result<Outgoing>),
    DragUnpacked(String, Result<Vec<PathBuf>>),
    Send(String, Result<Outgoing>),
    Receive(String, Result<(Incoming, String)>),
    Prefix(String, Result<(Outgoing, bool)>),
    Committed(String, Result<PathBuf>),
}
struct Work {
    epoch: u64,
    task: Task,
}
struct Session {
    file_clip_consent: Option<bool>,
    peer_file_clipboard: bool,
    file_clip_sequence: u64,
    file_clip_out: Option<String>,
    file_clip_in: Option<(String, u64)>,
    pending_file_clipboard: Option<(String, Vec<PathBuf>, u64, Instant)>,
    operation: &'static str,
    drag_virtual: Option<Arc<crate::virtual_files::VirtualFiles>>,
    drag_dropped: bool,
    drag_dropped_at: Option<Instant>,
    return_after_drop: Option<Instant>,
    probe: Option<(u64, Instant)>,
    probe_next: u64,
    probe_tick: Instant,
    drag_out: Option<(String, bool, u16)>,
    drag_return_lease: Option<u64>,
    drag_in: Option<(String, Option<Vec<PathBuf>>)>,
    drag_grant: Option<(String, u64)>,
    drag_consent: Option<bool>,
    link: Link,
    epoch: u64,
    hello: bool,
    sent_hello: bool,
    screen: Screen,
    local_screen: Screen,
    outgoing_lease: Option<(u64, bool, u16)>,
    incoming_lease: Option<u64>,
    lease_counter: u64,
    control_started: Instant,
    started: Instant,
    cancel_flags: BTreeMap<String, Arc<AtomicBool>>,
    ping: Instant,
    clip_poll: Instant,
    clip_sequence: u64,
    clip_mode: u8,
    pending_clipboard: Option<(String, Instant)>,
    clip_out: u64,
    clip_in: u64,
    outgoing: Option<Outgoing>,
    incoming: Option<Incoming>,
    pending_offer: Option<Offer>,
    busy_out: bool,
    busy_in: bool,
    jobs: VecDeque<PathBuf>,
    work_tx: SyncSender<Work>,
    work_rx: Receiver<Work>,
    file_activity: Instant,
    rate_start: Instant,
    rate: usize,
    _guard: Guard,
}
const DRAG_PREPARING_LIMIT: Duration = Duration::from_secs(10);
const DRAG_ARMING_LIMIT: Duration = Duration::from_secs(5);
const DRAG_ACTIVE_LIMIT: Duration = Duration::from_secs(60);
const DRAG_RETURN_LIMIT: Duration = Duration::from_secs(30);
const DRAG_FINISH_LIMIT: Duration = Duration::from_secs(180);

fn drag_deadline_reason(
    phase: u8,
    elapsed: Duration,
    returning: Option<Duration>,
    dropped: Option<Duration>,
) -> Option<(u8, &'static str)> {
    if returning.is_some_and(|age| age >= DRAG_RETURN_LIMIT) {
        return Some((19, "拖放返回等待超时"));
    }
    if dropped.is_some_and(|age| age >= DRAG_FINISH_LIMIT) {
        return Some((20, "目标复制完成回执超时"));
    }
    match phase {
        protocol::DRAG_PREPARING if elapsed >= DRAG_PREPARING_LIMIT => Some((16, "拖放准备超时")),
        protocol::DRAG_ARMING if elapsed >= DRAG_ARMING_LIMIT => Some((17, "拖放交接超时")),
        protocol::DRAG_ACTIVE if elapsed >= DRAG_ACTIVE_LIMIT => Some((18, "拖放落点等待超时")),
        _ => None,
    }
}

#[cfg(test)]
mod drag_deadline_tests {
    use super::*;

    #[test]
    fn each_drag_stage_expires_at_its_own_limit() {
        for (phase, limit, code) in [
            (protocol::DRAG_PREPARING, DRAG_PREPARING_LIMIT, 16),
            (protocol::DRAG_ARMING, DRAG_ARMING_LIMIT, 17),
            (protocol::DRAG_ACTIVE, DRAG_ACTIVE_LIMIT, 18),
        ] {
            assert!(
                drag_deadline_reason(phase, limit - Duration::from_millis(1), None, None).is_none()
            );
            assert_eq!(
                drag_deadline_reason(phase, limit, None, None).unwrap().0,
                code
            );
        }
        assert!(drag_deadline_reason(protocol::DRAG_IDLE, DRAG_ACTIVE_LIMIT, None, None).is_none());
        assert_eq!(
            drag_deadline_reason(
                protocol::DRAG_IDLE,
                Duration::ZERO,
                Some(DRAG_RETURN_LIMIT),
                None
            )
            .unwrap()
            .0,
            19
        );
        assert_eq!(
            drag_deadline_reason(
                protocol::DRAG_IDLE,
                Duration::ZERO,
                None,
                Some(DRAG_FINISH_LIMIT)
            )
            .unwrap()
            .0,
            20
        );
    }
    #[test]
    fn drag_identity_is_removed_after_cancellation() {
        let shared = Shared::new(&Settings::default());
        *shared.drag_transaction.lock().unwrap() = Some("first".into());
        assert!(shared.drag_transaction_alive("first"));
        assert!(!shared.drag_transaction_alive("other"));
        shared.clear_drag_transaction("other");
        assert!(shared.drag_transaction_alive("first"));
        shared.clear_drag_transaction("first");
        assert!(!shared.drag_transaction_alive("first"));
    }
}

impl Session {
    fn new(
        link: Link,
        epoch: u64,
        s: Arc<Shared>,
        desktop: Arc<dyn Desktop>,
        settings: &Settings,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel(8);
        let screen = desktop.screen();
        let lease_counter = link.nonce;
        let sequence = desktop.clipboard_sequence();
        s.connecting.store(true, SeqCst);
        s.local_requested.store(false, SeqCst);
        Self {
            file_clip_consent: None,
            peer_file_clipboard: false,
            file_clip_sequence: sequence,
            file_clip_out: None,
            file_clip_in: None,
            pending_file_clipboard: None,
            operation: "建立安全连接",
            drag_virtual: None,
            drag_dropped: false,
            drag_dropped_at: None,
            return_after_drop: None,
            probe: None,
            probe_next: 1,
            probe_tick: Instant::now(),
            drag_out: None,
            drag_return_lease: None,
            drag_in: None,
            drag_grant: None,
            drag_consent: None,
            link,
            epoch,
            hello: false,
            sent_hello: false,
            screen,
            local_screen: screen,
            outgoing_lease: None,
            incoming_lease: None,
            lease_counter,
            control_started: Instant::now(),
            started: Instant::now(),
            cancel_flags: BTreeMap::new(),
            ping: Instant::now(),
            clip_poll: Instant::now(),
            clip_sequence: sequence,
            clip_mode: settings.clipboard,
            pending_clipboard: None,
            clip_out: 0,
            clip_in: 0,
            outgoing: None,
            incoming: None,
            pending_offer: None,
            busy_out: false,
            busy_in: false,
            jobs: VecDeque::new(),
            work_tx: tx,
            work_rx: rx,
            file_activity: Instant::now(),
            rate_start: Instant::now(),
            rate: 0,
            _guard: Guard { shared: s, desktop },
        }
    }
    fn local(&mut self, s: &Shared, d: &dyn Desktop) -> Result<()> {
        self.return_after_drop = None;
        if !self.drag_dropped {
            self.cancel_drag(s)?;
        }
        s.mode.store(LOCAL, SeqCst);
        s.remote_drag_down.store(false, SeqCst);
        s.cooldown.store(ticks() + 120, Relaxed);
        d.release_all();
        if let Some((lease, right, _)) = self.outgoing_lease.take() {
            self.link.send(Message::Return { lease })?;
            {
                let y = (s.remote_y.load(Relaxed) as i64 * (self.local_screen.height - 1) as i64
                    / (self.screen.height - 1) as i64) as i32;
                d.warp(
                    self.local_screen.x
                        + if right {
                            self.local_screen.width - 4
                        } else {
                            3
                        },
                    self.local_screen.y + y.clamp(0, self.local_screen.height - 1),
                )?;
            }
        }
        if let Some(lease) = self.incoming_lease.take() {
            self.link.send(Message::Return { lease })?;
        }
        Ok(())
    }
    fn begin(&mut self, right: bool, fraction: u16, s: &Shared) -> Result<()> {
        if self.return_after_drop.is_some() {
            s.mode.store(LOCAL, SeqCst);
            return Ok(());
        }
        if !self.hello
            || !s.allow_input.load(Relaxed)
            || s.locked.load(Relaxed)
            || self.outgoing_lease.is_some()
            || self.incoming_lease.is_some()
        {
            s.local();
            return Ok(());
        }
        let lease = self.lease_counter;
        self.lease_counter = self.lease_counter.checked_add(1).ok_or("lease exhausted")?;
        self.outgoing_lease = Some((lease, right, fraction));
        self.control_started = Instant::now();
        s.mode.store(PENDING, SeqCst);
        self.link.send(Message::Take {
            lease,
            right,
            fraction,
            drag: self
                .drag_out
                .as_ref()
                .filter(|_| s.drag_phase.load(SeqCst) == protocol::DRAG_ARMING)
                .map(|v| v.0.clone()),
        })
    }
    fn cancel_drag(&mut self, s: &Shared) -> Result<()> {
        self.cancel_drag_reason(s, "用户取消跨屏拖放")
    }
    fn cancel_drag_reason(&mut self, s: &Shared, reason: &str) -> Result<()> {
        crate::diagnostics::trace(
            "session-cancel-drag",
            [
                s.mode.load(SeqCst) as u64,
                s.drag_phase.load(SeqCst) as u64,
                self.drag_dropped as u64,
            ],
        );
        self.return_after_drop = None;
        self.drag_return_lease = None;
        if let Some(files) = self.drag_virtual.take() {
            files.cancel();
        }
        self.drag_dropped = false;
        self.drag_dropped_at = None;
        let ids: Vec<String> = [
            self.drag_out.take().map(|v| v.0),
            self.drag_in.take().map(|v| v.0),
        ]
        .into_iter()
        .flatten()
        .collect();
        self.drag_grant = None;
        s.set_drag_phase(protocol::DRAG_IDLE);
        s.drag_cancel.store(false, SeqCst);
        s.view.lock().unwrap().native_drags.clear();
        for id in ids {
            s.clear_drag_transaction(&id);
            self.cancel(&id, s, false)?;
            self.link.send(Message::Cancel {
                id,
                reason: reason.into(),
            })?;
        }
        Ok(())
    }
    fn fail_transfer(&mut self, id: &str, reason: &str, s: &Shared, d: &dyn Desktop) -> Result<()> {
        s.error(&format!("文件传输失败：{reason}；连接仍可使用"));
        self.cancel(id, s, false)?;
        s.progress(id, 0, &format!("失败：{reason}"));
        if self.drag_out.as_ref().is_some_and(|v| v.0 == id)
            || self.drag_in.as_ref().is_some_and(|v| v.0 == id)
        {
            self.cancel_drag_reason(s, reason)?;
            self.local(s, d)?;
        } else {
            if self.file_clip_out.as_deref() == Some(id) {
                self.file_clip_out = None;
            }
            if self.file_clip_in.as_ref().is_some_and(|v| v.0 == id) {
                self.file_clip_in = None;
                self.pending_file_clipboard = None;
            }
            self.link.send(Message::Cancel {
                id: id.into(),
                reason: reason.into(),
            })?;
        }
        Ok(())
    }
    fn expire_drag(&mut self, s: &Shared, d: &dyn Desktop) -> Result<()> {
        if !self.hello {
            return Ok(());
        }
        let phase = s.drag_phase.load(SeqCst);
        let started = s.drag_phase_started.load(SeqCst);
        let returning = self.return_after_drop.map(|at| at.elapsed());
        let dropped = self.drag_dropped_at.map(|at| at.elapsed());
        let reason = drag_deadline_reason(
            phase,
            Duration::from_millis(ticks().saturating_sub(started)),
            returning,
            dropped,
        )
        .filter(|_| {
            returning.is_some()
                || dropped.is_some()
                || (phase != protocol::DRAG_IDLE && started != 0)
        });
        if let Some((code, reason)) = reason {
            crate::diagnostics::trace("drag-deadline", [code as u64, phase as u64, 0]);
            s.drag_cancel_reason.store(code, SeqCst);
            self.cancel_drag_reason(s, &format!("拖放超时[{code}]：{reason}"))?;
            self.local(s, d)?;
            s.error(&format!(
                "{reason}（原因码 {code}）；已恢复本机控制，连接保留"
            ));
            s.view.lock().unwrap().drag_status = format!("{reason}；源文件保留");
        }
        Ok(())
    }
    fn send_clipboard(&mut self, d: &dyn Desktop, settings: &Settings) -> Result<()> {
        if !self.hello || !matches!(settings.clipboard, 1 | 3 | 4) {
            return Err("clipboard sending is disabled".into());
        }
        if let Some(text) = d.clipboard_get()? {
            self.publish_clipboard(text, d)?;
        }
        Ok(())
    }
    fn cancel_file_clipboard(&mut self, s: &Shared) -> Result<()> {
        self.pending_file_clipboard = None;
        for id in [
            self.file_clip_out.take(),
            self.file_clip_in.take().map(|v| v.0),
        ]
        .into_iter()
        .flatten()
        {
            self.cancel(&id, s, true)?;
            s.progress(&id, 0, "文件复制同步已取消，源文件保留");
        }
        Ok(())
    }
    fn poll_file_clipboard(
        &mut self,
        d: &dyn Desktop,
        settings: &Settings,
        s: &Shared,
    ) -> Result<()> {
        if !settings.file_clipboard || !self.peer_file_clipboard {
            self.file_clip_sequence = d.clipboard_sequence();
            return Ok(());
        }
        if let Some((id, paths, sequence, started)) = self.pending_file_clipboard.take() {
            if sequence != d.clipboard_sequence() {
                s.progress(&id, 0, "剪贴板已更新，保留新内容；文件未放入剪贴板");
                self.file_clip_in = None;
                self.link.send(Message::Cancel {
                    id,
                    reason: "接收端剪贴板已更新".into(),
                })?;
            } else {
                match d.clipboard_files_set(&paths) {
                    Ok(()) => {
                        self.file_clip_sequence = d.clipboard_sequence();
                        self.clip_sequence = self.file_clip_sequence;
                        self.file_clip_in = None;
                        let size = s
                            .view
                            .lock()
                            .unwrap()
                            .transfers
                            .iter()
                            .find(|t| t.id == id)
                            .map_or(0, |t| t.size);
                        s.progress(&id, size, "已就绪：可在桌面/文件夹右键粘贴（源文件保留）");
                        self.link.send(Message::Complete { id })?;
                    }
                    Err(_) if started.elapsed() < Duration::from_secs(3) => {
                        self.pending_file_clipboard = Some((id, paths, sequence, started))
                    }
                    Err(_) => {
                        self.file_clip_in = None;
                        s.progress(&id, 0, "剪贴板持续被占用，请重新复制源文件");
                        self.link.send(Message::Cancel {
                            id,
                            reason: "剪贴板持续被占用".into(),
                        })?;
                    }
                }
            }
        }
        let sequence = d.clipboard_sequence();
        if sequence == self.file_clip_sequence
            || self.busy_out
            || self.outgoing.is_some()
            || !self.jobs.is_empty()
            || self.drag_out.is_some()
            || self.file_clip_out.is_some()
        {
            return Ok(());
        }
        let paths = match d.clipboard_files_get() {
            Ok(Some(paths)) => paths,
            Ok(None) => {
                self.file_clip_sequence = sequence;
                return Ok(());
            }
            Err(_) => {
                self.file_clip_sequence = sequence;
                s.error("文件剪贴板无法同步：仅支持复制普通本地文件/文件夹，不支持剪切、云占位或超限项目");
                return Ok(());
            }
        };
        self.file_clip_sequence = sequence;
        let id = protocol::random_id()?;
        self.file_clip_out = Some(id.clone());
        self.busy_out = true;
        s.transfer(
            &Offer {
                id: id.clone(),
                name: "复制的文件/文件夹".into(),
                size: 0,
                hash: String::new(),
            },
            false,
        );
        s.progress(&id, 0, "正在准备复制文件；对端就绪后才能右键粘贴");
        let flag = Arc::new(AtomicBool::new(false));
        self.cancel_flags.insert(id.clone(), flag.clone());
        let staging = settings.receive_dir.join(".livedrop-clipboard/outbound");
        let tx = self.work_tx.clone();
        let epoch = self.epoch;
        thread::spawn(move || {
            let result = crate::bundle::pack(&paths, &staging, &id, &flag)
                .and_then(|path| files::prepare_send_cancellable(&path, id.clone(), Some(&flag)));
            let _ = tx.send(Work {
                epoch,
                task: Task::Send(id, result),
            });
        });
        Ok(())
    }
    fn publish_clipboard(&mut self, text: String, d: &dyn Desktop) -> Result<()> {
        if text.len() > protocol::MAX_TEXT || text.contains('\0') {
            return Err("invalid clipboard text".into());
        }
        self.clip_out = self
            .clip_out
            .checked_add(1)
            .ok_or("clipboard sequence exhausted")?;
        self.link.send(Message::Clipboard {
            seq: self.clip_out,
            hash: protocol::hash(text.as_bytes()),
            text,
        })?;
        self.clip_sequence = d.clipboard_sequence();
        Ok(())
    }
    fn accept(&mut self, id: &str, accepted: bool, settings: &Settings, s: &Shared) -> Result<()> {
        let Some(offer) = self.pending_offer.take() else {
            return Ok(());
        };
        if offer.id != id {
            self.pending_offer = Some(offer);
            return Ok(());
        }
        s.view.lock().unwrap().offers.retain(|o| o.id != id);
        if !accepted {
            s.progress(id, 0, "已拒绝");
            return self.link.send(Message::Cancel {
                id: id.into(),
                reason: "接收端拒绝".into(),
            });
        }
        self.busy_in = true;
        self.cancel_flags
            .insert(id.to_string(), Arc::new(AtomicBool::new(false)));
        let directory = settings.receive_dir.clone();
        let tx = self.work_tx.clone();
        let epoch = self.epoch;
        let id = id.to_string();
        thread::spawn(move || {
            let result = files::prepare_receive(&directory, offer);
            let _ = tx.send(Work {
                epoch,
                task: Task::Receive(id, result),
            });
        });
        Ok(())
    }
    fn cancel(&mut self, id: &str, s: &Shared, notify: bool) -> Result<()> {
        let mut found = false;
        if let Some(flag) = self.cancel_flags.get(id) {
            flag.store(true, SeqCst);
            found = true;
        }
        if self.outgoing.as_ref().is_some_and(|f| f.offer.id == id) {
            self.outgoing.take();
            found = true;
        }
        if self.incoming.as_ref().is_some_and(|f| f.offer.id == id) {
            self.incoming.take();
            found = true;
        }
        if self.pending_offer.as_ref().is_some_and(|f| f.id == id) {
            self.pending_offer.take();
            found = true;
            s.view.lock().unwrap().offers.retain(|f| f.id != id);
        }
        if found {
            s.progress(id, 0, "已取消；可重新发送续传");
            if notify {
                self.link.send(Message::Cancel {
                    id: id.into(),
                    reason: "用户取消".into(),
                })?;
            }
        }
        Ok(())
    }
    fn message(
        &mut self,
        m: Message,
        s: &Shared,
        d: &dyn Desktop,
        settings: &Settings,
    ) -> Result<()> {
        self.operation = match &m {
            Message::Take { .. } => "接收控制交接",
            Message::Grant { .. } => "确认跨屏控制",
            Message::Input { .. } => "注入远端输入",
            Message::DragManifest { .. } => "接收目录信息",
            Message::DragReady { .. } => "结束源端拖放并切换",
            Message::DragOffer(_) => "接收拖放文件包",
            Message::Chunk { .. }
            | Message::Accept { .. }
            | Message::Ack { .. }
            | Message::Finish { .. }
            | Message::Complete { .. } => "文件传输与校验",
            _ => "处理会话消息",
        };
        if !self.hello && !matches!(m, Message::Hello { .. } | Message::Ping {}) {
            return Err("message before Hello".into());
        }
        match m {
            Message::Hello {
                version,
                name,
                screen,
            } => {
                if self.hello
                    || version != protocol::VERSION
                    || !screen.valid()
                    || name.len() > 256
                    || name.chars().any(char::is_control)
                {
                    return Err("invalid Hello".into());
                }
                self.hello = true;
                self.screen = screen;
                s.remote_w.store(screen.width, Relaxed);
                s.remote_h.store(screen.height, Relaxed);
                s.connected.store(true, SeqCst);
                s.connecting.store(false, SeqCst);
                s.error("");
                s.view.lock().unwrap().peer = name;
                s.status("已连接 · TLS 1.3 双向认证");
            }
            Message::Ping {} => {}
            Message::Latency { id, reply } => {
                if !reply {
                    self.link.send(Message::Latency { id, reply: true })?;
                } else if let Some((_, start)) = self.probe.take().filter(|p| p.0 == id) {
                    s.view.lock().unwrap().network_rtt_ms =
                        Some(start.elapsed().as_millis() as u64);
                }
            }
            Message::Take {
                lease,
                right,
                fraction,
                drag,
            } => {
                let drag_paths = drag.as_ref().and_then(|id| {
                    self.drag_in
                        .as_ref()
                        .filter(|v| &v.0 == id)
                        .and_then(|v| v.1.clone())
                });
                if lease == 0
                    || !s.allow_input.load(Relaxed)
                    || s.locked.load(Relaxed)
                    || s.mode.load(SeqCst) != LOCAL
                    || self.incoming_lease.is_some()
                    || self.outgoing_lease.is_some()
                    || !d.can_switch()
                    || (drag.is_some()
                        && (self.drag_virtual.is_none()
                            || !self
                                .drag_in
                                .as_ref()
                                .is_some_and(|v| drag.as_ref() == Some(&v.0))
                            || !settings.allow_drag
                            || !d.native_drag_available()))
                {
                    self.link.send(Message::Return { lease })?;
                } else {
                    self.incoming_lease = Some(lease);
                    s.mode.store(RECEIVING, SeqCst);
                    d.release_all();
                    d.inject(&Input::Move {
                        x: if right {
                            1
                        } else {
                            self.local_screen.width - 2
                        },
                        y: (fraction as i64 * (self.local_screen.height - 1) as i64 / 65535) as i32,
                    })?;
                    if let Some(id) = drag {
                        s.set_drag_phase(protocol::DRAG_ACTIVE);
                        s.remote_drag_down.store(true, SeqCst);
                        // The OLE IDropSource reads remote_drag_down and owns
                        // the drag. Injecting another left press into Explorer
                        // starts a separate desktop selection/drag session.
                        self.drag_grant = Some((id.clone(), lease));
                        s.view.lock().unwrap().native_drags.push(NativeDrag {
                            id,
                            local_pointer: false,
                            paths: drag_paths.unwrap_or_default(),
                            virtual_files: self.drag_virtual.clone(),
                        });
                        d.notify_drag();
                    } else {
                        self.link.send(Message::Grant { lease })?;
                    }
                }
            }
            Message::Grant { lease } => {
                if let Some((active, right, fraction)) = self.outgoing_lease {
                    if active == lease
                        && s.mode.load(SeqCst) == PENDING
                        && s.allow_input.load(Relaxed)
                        && !s.locked.load(Relaxed)
                        && (d.can_switch()
                            || (self.drag_out.is_some()
                                && s.drag_phase.load(SeqCst) == protocol::DRAG_ARMING
                                && d.can_switch_drag()))
                    {
                        s.remote_x
                            .store(if right { 1 } else { self.screen.width - 2 }, Relaxed);
                        s.remote_y.store(
                            (fraction as i64 * (self.screen.height - 1) as i64 / 65535) as i32,
                            Relaxed,
                        );
                        d.warp(
                            self.local_screen.x + self.local_screen.width / 2,
                            self.local_screen.y + self.local_screen.height / 2,
                        )?;
                        let (x, y) = d.cursor();
                        s.anchor_x.store(x, Relaxed);
                        s.anchor_y.store(y, Relaxed);
                        s.mode.store(SENDING, SeqCst);
                        if self.drag_out.is_some() && !self.drag_dropped {
                            s.set_drag_phase(protocol::DRAG_ACTIVE);
                            // A physical release while PENDING was not forwarded
                            // by the input hook. Replay that state after Grant,
                            // or the receiving native drag keeps holding forever.
                            if s.physical_buttons.load(SeqCst) & 1 == 0 {
                                self.link.send(Message::Input {
                                    lease,
                                    event: Input::Button {
                                        button: 1,
                                        down: false,
                                    },
                                })?;
                            }
                            s.view.lock().unwrap().drag_status =
                                "拖放已跨屏；移到目标桌面/文件夹后松开左键".into();
                        }
                    } else {
                        self.local(s, d)?;
                    }
                }
            }
            Message::Return { lease } => {
                if self.outgoing_lease.is_some_and(|o| o.0 == lease)
                    || self.incoming_lease == Some(lease)
                {
                    self.local(s, d)?;
                }
            }
            Message::Input { lease, event } => {
                if self.incoming_lease == Some(lease)
                    && s.mode.load(SeqCst) == RECEIVING
                    && s.allow_input.load(Relaxed)
                    && !s.locked.load(Relaxed)
                {
                    if !event.valid(self.local_screen) {
                        return Err("invalid input event".into());
                    }
                    if let Input::Button { button: 1, down } = &event {
                        if self.drag_in.is_some() || self.drag_out.is_some() {
                            crate::diagnostics::trace(
                                "peer-drag-button",
                                [
                                    *down as u64,
                                    self.drag_dropped as u64,
                                    s.drag_phase.load(SeqCst) as u64,
                                ],
                            );
                        }
                        s.remote_drag_down.store(*down, SeqCst);
                        if !down && s.drag_phase.load(SeqCst) == protocol::DRAG_PREPARING {
                            s.drag_cancel.store(true, SeqCst);
                        }
                        if self.drag_in.is_some() && !self.drag_dropped {
                            // A native file handoff has no matching injected
                            // mouse-down. Its release belongs to OLE, not the
                            // desktop's ordinary click stream.
                            return Ok(());
                        }
                    }
                    d.inject(&event)?;
                }
            }
            Message::Clipboard { seq, hash, text } => {
                if text.len() > protocol::MAX_TEXT
                    || text.contains('\0')
                    || !protocol::hex(&hash, 64)
                    || hash != protocol::hash(text.as_bytes())
                    || seq <= self.clip_in
                {
                    return Err("invalid clipboard frame".into());
                }
                self.clip_in = seq;
                if matches!(settings.clipboard, 2..=4) {
                    self.pending_clipboard = Some((text, Instant::now()));
                }
            }
            Message::FileClipboardConsent { enabled } => {
                s.peer_file_clipboard.store(enabled, SeqCst);
                self.peer_file_clipboard = enabled;
                if !enabled {
                    self.cancel_file_clipboard(s)?;
                }
            }
            Message::FileClipboardOffer(offer) => {
                if !settings.file_clipboard
                    || !self.peer_file_clipboard
                    || self.file_clip_in.is_some()
                    || self.incoming.is_some()
                    || self.pending_offer.is_some()
                    || self.busy_in
                    || self.drag_in.is_some()
                    || offer.size > crate::bundle::MAX_BYTES + 2 * 1024 * 1024 + 12
                {
                    self.link.send(Message::Cancel {
                        id: offer.id,
                        reason: "文件剪贴板未授权或接收端忙".into(),
                    })?;
                } else {
                    self.file_clip_in = Some((offer.id.clone(), d.clipboard_sequence()));
                    s.transfer(&offer, true);
                    s.progress(&offer.id, 0, "正在接收复制文件；完成后可右键粘贴");
                    let mut staged = settings.clone();
                    staged.receive_dir = settings
                        .receive_dir
                        .join(".livedrop-clipboard/inbound")
                        .join(&offer.id);
                    self.pending_offer = Some(offer.clone());
                    self.accept(&offer.id, true, &staged, s)?;
                }
            }
            Message::DragConsent { enabled } => {
                s.peer_drag.store(enabled, SeqCst);
                if !enabled {
                    self.cancel_drag(s)?;
                }
            }
            Message::DragManifest {
                id,
                entries,
                return_lease,
            } => {
                if !settings.allow_drag
                    || !settings.allow_input
                    || !d.native_drag_available()
                    || s.locked.load(SeqCst)
                    || self.drag_in.is_some()
                    || self.drag_out.is_some()
                    || (return_lease.is_some()
                        && !(self
                            .outgoing_lease
                            .is_some_and(|v| Some(v.0) == return_lease)
                            && s.mode.load(SeqCst) == SENDING
                            && s.physical_buttons.load(SeqCst) & 1 != 0))
                {
                    self.link.send(Message::Cancel {
                        id,
                        reason: "原生拖放未授权或正在处理其他拖放".into(),
                    })?;
                } else {
                    let files = crate::virtual_files::VirtualFiles::new(entries)?;
                    let label = files
                        .entries
                        .iter()
                        .filter(|e| e.parts.len() == 1)
                        .map(|e| e.parts[0].as_str())
                        .collect::<Vec<_>>()
                        .join("、");
                    let total = files.entries.iter().map(|e| e.size).sum();
                    s.transfer(
                        &Offer {
                            id: id.clone(),
                            name: label,
                            size: total,
                            hash: String::new(),
                        },
                        true,
                    );
                    self.drag_in = Some((id.clone(), None));
                    s.drag_cancel_reason.store(0, SeqCst);
                    *s.drag_transaction.lock().unwrap() = Some(id.clone());
                    s.set_drag_phase(protocol::DRAG_PREPARING);
                    self.drag_return_lease = return_lease;
                    self.drag_virtual = Some(files);
                    self.drag_dropped = false;
                    s.view.lock().unwrap().drag_status =
                        "文件夹结构已准备；文件大小决定后台填充耗时，未完成前请勿当作完整文件使用"
                            .into();
                    self.link.send(Message::DragReady { id })?;
                }
            }
            Message::DragDropped { id } => {
                if self.drag_out.as_ref().is_some_and(|v| v.0 == id) {
                    self.drag_dropped = true;
                    self.drag_dropped_at = Some(Instant::now());
                    s.set_drag_phase(protocol::DRAG_IDLE);
                    s.view.lock().unwrap().drag_status =
                        "目标已接受拖放，文件仍在后台传输；尚未完成".into();
                    if self.return_after_drop.is_some() {
                        self.local(s, d)?;
                    }
                }
            }
            Message::DragOffer(offer) => {
                if !settings.allow_drag
                    || !s.allow_input.load(SeqCst)
                    || s.locked.load(SeqCst)
                    || !d.native_drag_available()
                    || !self.drag_in.as_ref().is_some_and(|v| v.0 == offer.id)
                    || self.drag_out.is_some()
                    || self.pending_offer.is_some()
                    || self.incoming.is_some()
                    || self.busy_in
                    || offer.size > crate::bundle::MAX_BYTES + 2 * 1024 * 1024 + 12
                {
                    self.link.send(Message::Cancel {
                        id: offer.id,
                        reason: "原生拖放未授权或接收端忙".into(),
                    })?;
                } else {
                    let mut staged = settings.clone();
                    staged.receive_dir = settings
                        .receive_dir
                        .join(".livedrop-drag/inbound")
                        .join(&offer.id);
                    if let Some(row) = s
                        .view
                        .lock()
                        .unwrap()
                        .transfers
                        .iter_mut()
                        .find(|r| r.id == offer.id)
                    {
                        row.size = offer.size;
                    }
                    self.pending_offer = Some(offer.clone());
                    s.view.lock().unwrap().drag_status =
                        "文件内容后台传输中；目录出现不代表完成，请查看进度".into();
                    self.accept(&offer.id, true, &staged, s)?;
                }
            }
            Message::DragReady { id } => {
                crate::diagnostics::trace(
                    "peer-drag-ready",
                    [
                        s.mode.load(SeqCst) as u64,
                        s.drag_phase.load(SeqCst) as u64,
                        0,
                    ],
                );
                if let Some((_, right, fraction)) = self.drag_out.as_ref().filter(|v| v.0 == id) {
                    let (right, fraction) = (*right, *fraction);
                    if !d.can_switch_drag() || !settings.allow_drag || s.locked.load(SeqCst) {
                        self.cancel_drag(s)?;
                    } else {
                        s.set_drag_phase(protocol::DRAG_ARMING);
                        d.cancel_source_drag()?;
                        if let Some(lease) = self.drag_return_lease {
                            if self.incoming_lease != Some(lease)
                                || s.mode.load(SeqCst) != RECEIVING
                            {
                                return Err("invalid drag return lease".into());
                            }
                            self.incoming_lease = None;
                            s.mode.store(LOCAL, SeqCst);
                            s.remote_drag_down.store(false, SeqCst);
                            d.release_all();
                            s.set_drag_phase(protocol::DRAG_ACTIVE);
                            self.link.send(Message::DragReturn {
                                id,
                                lease,
                                fraction,
                            })?;
                        } else {
                            self.begin(right, fraction, s)?;
                        }
                    }
                }
            }
            Message::DragReturn {
                id,
                lease,
                fraction,
            } => {
                crate::diagnostics::trace(
                    "peer-drag-return",
                    [
                        s.mode.load(SeqCst) as u64,
                        (s.physical_buttons.load(SeqCst) & 1) as u64,
                        0,
                    ],
                );
                let valid = self.drag_return_lease == Some(lease)
                    && self.drag_in.as_ref().is_some_and(|v| v.0 == id)
                    && s.mode.load(SeqCst) == SENDING
                    && s.physical_buttons.load(SeqCst) & 1 != 0
                    && s.allow_input.load(SeqCst)
                    && settings.allow_drag
                    && !s.locked.load(SeqCst);
                let Some((_, right, _)) = self.outgoing_lease.filter(|v| v.0 == lease && valid)
                else {
                    self.cancel_drag(s)?;
                    return Ok(());
                };
                self.outgoing_lease = None;
                s.mode.store(LOCAL, SeqCst);
                s.cooldown.store(ticks() + 120, Relaxed);
                s.set_drag_phase(protocol::DRAG_ACTIVE);
                d.release_all();
                d.warp(
                    self.local_screen.x
                        + if right {
                            self.local_screen.width - 12
                        } else {
                            11
                        },
                    self.local_screen.y
                        + (fraction as i64 * (self.local_screen.height - 1) as i64 / 65535) as i32,
                )?;
                if !d.prepare_local_drag()? {
                    self.cancel_drag(s)?;
                    d.release_all();
                    return Ok(());
                }
                s.view.lock().unwrap().native_drags.push(NativeDrag {
                    id,
                    local_pointer: true,
                    paths: Vec::new(),
                    virtual_files: self.drag_virtual.clone(),
                });
                d.notify_drag();
            }
            Message::DragResult { id, accepted } => {
                if self.drag_out.as_ref().is_some_and(|v| v.0 == id) {
                    s.view.lock().unwrap().drag_status = if accepted {
                        "完成：目标已复制并校验，源文件保留"
                    } else {
                        "拖放已取消或目标不接受；源文件保留"
                    }
                    .into();
                    self.drag_out = None;
                    s.clear_drag_transaction(&id);
                    self.drag_return_lease = None;
                    self.drag_dropped = false;
                    self.drag_dropped_at = None;
                    s.set_drag_phase(protocol::DRAG_IDLE);
                    let mut view = s.view.lock().unwrap();
                    if let Some(t) = view.transfers.iter_mut().find(|t| t.id == id) {
                        t.progress = if accepted { t.size } else { t.progress };
                        t.state = if accepted {
                            "完成 · 目标复制成功"
                        } else {
                            "失败/取消 · 源文件保留"
                        }
                        .into();
                    }
                    drop(view);
                    if self.return_after_drop.is_some() {
                        self.local(s, d)?;
                    }
                    if !accepted {
                        self.cancel(&id, s, true)?;
                        self.local(s, d)?;
                    }
                }
            }
            Message::Offer(offer) => {
                offer.validate()?;
                if self.pending_offer.is_some() || self.incoming.is_some() || self.busy_in {
                    return Err("too many incoming transfers".into());
                }
                s.transfer(&offer, true);
                s.view.lock().unwrap().offers.push(offer.clone());
                self.pending_offer = Some(offer.clone());
                self.file_activity = Instant::now();
                if settings.auto_accept {
                    self.accept(&offer.id, true, settings, s)?;
                }
            }
            Message::Accept { id, offset, prefix } => {
                if !protocol::hex(&prefix, 64) {
                    return Err("invalid resume hash".into());
                }
                let Some(mut outgoing) = self.outgoing.take() else {
                    return Ok(());
                };
                if outgoing.offer.id != id {
                    self.outgoing = Some(outgoing);
                    return Ok(());
                }
                if offset > outgoing.offer.size {
                    return Err("resume offset beyond size".into());
                }
                self.busy_out = true;
                self.cancel_flags
                    .insert(id.clone(), Arc::new(AtomicBool::new(false)));
                let tx = self.work_tx.clone();
                let epoch = self.epoch;
                thread::spawn(move || {
                    let result = (|| {
                        let matches = files::digest(&mut outgoing.file, offset)? == prefix;
                        outgoing.file.seek(SeekFrom::Start(offset))?;
                        outgoing.offset = offset;
                        outgoing.waiting = false;
                        Ok((outgoing, matches))
                    })();
                    let _ = tx.send(Work {
                        epoch,
                        task: Task::Prefix(id, result),
                    });
                });
            }
            Message::Restart { id } => {
                if let Some(f) = self.incoming.as_mut().filter(|f| f.offer.id == id) {
                    f.restart()?;
                    self.link.send(Message::Accept {
                        id,
                        offset: 0,
                        prefix: protocol::hash(b""),
                    })?;
                }
            }
            Message::Chunk { id, offset, data } => {
                if data.len() > protocol::CHUNK.div_ceil(3) * 4 {
                    return Err("oversize file chunk".into());
                }
                if let Some(f) = self.incoming.as_mut().filter(|f| f.offer.id == id) {
                    let bytes = STANDARD.decode(data)?;
                    f.append(offset, &bytes)?;
                    self.file_activity = Instant::now();
                    s.progress(&id, f.offset, "接收中");
                    self.link.send(Message::Ack {
                        id,
                        offset: f.offset,
                    })?;
                }
            }
            Message::Ack { id, offset } => {
                if self.outgoing.as_ref().is_some_and(|f| {
                    f.offer.id == id && (offset != f.offset || !f.waiting || f.finishing)
                }) {
                    self.fail_transfer(&id, "文件确认偏移不符或重复", s, d)?;
                } else if let Some(f) = self.outgoing.as_mut().filter(|f| f.offer.id == id) {
                    f.waiting = false;
                    self.file_activity = Instant::now();
                    s.progress(&id, offset, "发送中");
                }
            }
            Message::Finish { id } => {
                if let Some(f) = self.incoming.take() {
                    if f.offer.id != id {
                        self.incoming = Some(f);
                        return Ok(());
                    }
                    self.busy_in = true;
                    let cancel = Arc::new(AtomicBool::new(false));
                    self.cancel_flags.insert(id.clone(), cancel.clone());
                    s.progress(&id, f.offset, "正在 SHA-256 校验");
                    let tx = self.work_tx.clone();
                    let epoch = self.epoch;
                    thread::spawn(move || {
                        let result = f.commit_cancellable(&cancel);
                        let _ = tx.send(Work {
                            epoch,
                            task: Task::Committed(id, result),
                        });
                    });
                }
            }
            Message::Complete { id } => {
                if self.file_clip_out.as_ref() == Some(&id) {
                    self.file_clip_out = None;
                }
                if self.outgoing.as_ref().is_some_and(|f| {
                    f.offer.id == id && (f.offset != f.offer.size || !f.waiting || !f.finishing)
                }) {
                    self.fail_transfer(&id, "文件完成消息提前到达", s, d)?;
                } else if let Some(f) = self.outgoing.as_ref().filter(|f| f.offer.id == id) {
                    s.progress(
                        &id,
                        f.offer.size,
                        if self.drag_out.as_ref().is_some_and(|v| v.0 == id) {
                            "网络已校验，等待 Windows 目标复制完成"
                        } else {
                            "完成 · SHA-256 已校验"
                        },
                    );
                    self.outgoing.take();
                }
            }
            Message::Cancel { id, reason } => {
                if self.file_clip_out.as_ref() == Some(&id) {
                    self.file_clip_out = None;
                }
                if self.file_clip_in.as_ref().is_some_and(|v| v.0 == id) {
                    self.file_clip_in = None;
                    self.pending_file_clipboard = None;
                }
                if reason.len() > 256 {
                    return Err("invalid cancellation".into());
                }
                self.cancel(&id, s, false)?;
                s.progress(&id, 0, "对方取消或校验失败");
                if self.drag_out.as_ref().is_some_and(|v| v.0 == id)
                    || self.drag_in.as_ref().is_some_and(|v| v.0 == id)
                {
                    if let Some(files) = self.drag_virtual.take() {
                        files.cancel();
                    }
                    self.drag_out = None;
                    self.drag_in = None;
                    s.clear_drag_transaction(&id);
                    self.drag_dropped = false;
                    self.drag_dropped_at = None;
                    self.drag_grant = None;
                    self.drag_return_lease = None;
                    self.return_after_drop = None;
                    s.set_drag_phase(protocol::DRAG_IDLE);
                    s.view.lock().unwrap().drag_status =
                        format!("对方取消拖放：{reason}；源文件保留");
                    self.local(s, d)?;
                }
            }
        }
        Ok(())
    }
    fn tick(
        &mut self,
        s: &Shared,
        d: &dyn Desktop,
        settings: &Settings,
        hooks: &Receiver<Hook>,
    ) -> Result<()> {
        if self.clip_mode != settings.clipboard {
            self.clip_mode = settings.clipboard;
            self.clip_sequence = d.clipboard_sequence();
            self.pending_clipboard = None;
        }
        self.expire_drag(s, d)?;
        self.operation = "网络收发/协议解码";
        let messages = self.link.poll()?;
        if self.link.authenticated && !self.sent_hello {
            self.link.send(Message::Hello {
                version: protocol::VERSION,
                name: settings.name.clone(),
                screen: self.local_screen,
            })?;
            self.sent_hello = true;
        }
        if self.rate_start.elapsed() >= Duration::from_secs(1) {
            self.rate = 0;
            self.rate_start = Instant::now();
        }
        self.rate += messages.len();
        if self.rate > 4000 {
            let id = self
                .outgoing
                .as_ref()
                .map(|f| f.offer.id.clone())
                .or_else(|| self.incoming.as_ref().map(|f| f.offer.id.clone()))
                .or_else(|| self.pending_offer.as_ref().map(|f| f.id.clone()))
                .or_else(|| self.drag_out.as_ref().map(|v| v.0.clone()))
                .or_else(|| self.drag_in.as_ref().map(|v| v.0.clone()))
                .or_else(|| self.file_clip_out.clone())
                .or_else(|| self.file_clip_in.as_ref().map(|v| v.0.clone()));
            if let Some(id) = id {
                self.fail_transfer(&id, "消息速率超过每秒 4000 条", s, d)?;
                self.rate = 0;
                self.rate_start = Instant::now();
            } else {
                return Err("message rate limit without active file transfer".into());
            }
        }
        for m in messages {
            self.message(m, s, d, settings)?;
        }
        if self.link.authenticated && self.link.last_rx.elapsed() > Duration::from_secs(5) {
            return Err("heartbeat timeout".into());
        }
        if !self.hello {
            if self.started.elapsed() > Duration::from_secs(8) {
                return Err("Hello timeout".into());
            }
            return Ok(());
        }
        let consent = settings.allow_drag
            && settings.allow_input
            && d.native_drag_available()
            && !s.locked.load(SeqCst);
        if self.drag_consent != Some(consent) {
            self.link.send(Message::DragConsent { enabled: consent })?;
            self.drag_consent = Some(consent);
        }
        if self.file_clip_consent != Some(settings.file_clipboard) {
            self.file_clip_consent = Some(settings.file_clipboard);
            self.file_clip_sequence = d.clipboard_sequence();
            self.link.send(Message::FileClipboardConsent {
                enabled: settings.file_clipboard,
            })?;
            if !settings.file_clipboard {
                self.cancel_file_clipboard(s)?;
            }
        }
        if s.local_requested.swap(false, SeqCst) {
            self.local(s, d)?;
        }
        if s.drag_cancel.swap(false, SeqCst)
            || self.drag_virtual.as_ref().is_some_and(|v| v.is_cancelled())
            || (!consent && (self.drag_in.is_some() || self.drag_out.is_some()))
        {
            self.cancel_drag(s)?;
            self.local(s, d)?;
        }
        if s.ui_watchdog.load(SeqCst)
            && ticks().saturating_sub(s.ui_pulse.load(SeqCst)) > 2000
            && (self.outgoing_lease.is_some() || self.incoming_lease.is_some())
        {
            self.local(s, d)?;
            s.error("界面响应超时，已恢复本机控制；连接保留");
        }
        if s.mode.load(SeqCst) == PENDING && self.control_started.elapsed() > Duration::from_secs(2)
        {
            self.local(s, d)?;
        }
        let screen = d.screen();
        if screen.x != self.local_screen.x
            || screen.y != self.local_screen.y
            || screen.width != self.local_screen.width
            || screen.height != self.local_screen.height
        {
            return Err("display configuration changed; reconnect".into());
        }
        if ((!s.allow_input.load(Relaxed) || s.locked.load(Relaxed))
            || (s.mode.load(SeqCst) == LOCAL && self.return_after_drop.is_none()))
            && (self.outgoing_lease.is_some() || self.incoming_lease.is_some())
        {
            self.local(s, d)?;
        }
        // A Shell target may copy a large file synchronously before it sends
        // DragDropped/DragFinished. The mouse is already local and all injected
        // input has been released; a two-second DROP fuse cancelled healthy
        // copies in progress. User cancellation, disconnect and the existing
        // UI/network watchdog still retire a stalled transaction.
        let mut pending_move = None;
        for _ in 0..256 {
            let Ok(event) = hooks.try_recv() else {
                break;
            };
            match event {
                Hook::Return => {
                    if let Some(event) = pending_move.take() {
                        self.forward_input(event, s)?;
                    }
                    if s.mode.load(SeqCst) == SENDING {
                        if let Some((_, right, _)) = self.outgoing_lease.filter(|_| {
                            self.drag_out.is_some()
                                && !self.drag_dropped
                                && s.physical_buttons.load(SeqCst) & 1 == 0
                        }) {
                            // Mouse-up was forwarded above. Keep the peer's
                            // native drop alive until it acknowledges the drop;
                            // returning the pointer must not cancel its copy.
                            self.return_after_drop = Some(Instant::now());
                            s.mode.store(LOCAL, SeqCst);
                            s.set_drag_phase(protocol::DRAG_IDLE);
                            s.cooldown.store(ticks() + 120, Relaxed);
                            d.release_all();
                            let y = (s.remote_y.load(Relaxed) as i64
                                * (self.local_screen.height - 1) as i64
                                / (self.screen.height - 1) as i64)
                                as i32;
                            d.warp(
                                self.local_screen.x
                                    + if right {
                                        self.local_screen.width - 4
                                    } else {
                                        3
                                    },
                                self.local_screen.y + y.clamp(0, self.local_screen.height - 1),
                            )?;
                        } else {
                            self.local(s, d)?;
                        }
                    }
                }
                Hook::Begin { right, fraction } => {
                    if let Some(event) = pending_move.take() {
                        self.forward_input(event, s)?;
                    }
                    self.begin(right, fraction, s)?;
                }
                Hook::Event(event) => {
                    if matches!(event, Input::Move { .. }) {
                        pending_move = Some(event);
                    } else {
                        if let Some(event) = pending_move.take() {
                            self.forward_input(event, s)?;
                        }
                        self.forward_input(event, s)?;
                    }
                }
            }
        }
        if let Some(event) = pending_move {
            self.forward_input(event, s)?;
        }
        if self.ping.elapsed() >= Duration::from_millis(500) {
            self.link.send(Message::Ping {})?;
            self.ping = Instant::now();
        }
        if self.probe_tick.elapsed() >= Duration::from_secs(2) {
            self.probe_tick = Instant::now();
            let id = self.probe_next;
            self.probe_next = self.probe_next.checked_add(1).ok_or("probe exhausted")?;
            self.probe = Some((id, Instant::now()));
            self.link.send(Message::Latency { id, reply: false })?;
        }
        if self.clip_poll.elapsed() >= Duration::from_millis(200) {
            self.clip_poll = Instant::now();
            if let Some((text, started)) = self.pending_clipboard.take() {
                match d.clipboard_set(&text) {
                    Ok(()) => self.clip_sequence = d.clipboard_sequence(),
                    Err(_) => {
                        if started.elapsed() < Duration::from_secs(3) {
                            self.pending_clipboard = Some((text, started));
                        } else {
                            s.error("系统剪贴板持续被占用，文字未同步；连接仍可使用");
                        }
                    }
                }
            }
            self.poll_file_clipboard(d, settings, s)?;
            let seq = d.clipboard_sequence();
            if seq != self.clip_sequence {
                if matches!(settings.clipboard, 1 | 3) {
                    match d.clipboard_get() {
                        Ok(Some(text))
                            if text.len() <= protocol::MAX_TEXT && !text.contains('\0') =>
                        {
                            self.publish_clipboard(text, d)?
                        }
                        Ok(_) => {
                            self.clip_sequence = seq;
                        }
                        Err(_) => {
                            s.error("系统剪贴板暂不可读，将重试；连接仍可使用");
                        }
                    }
                } else {
                    self.clip_sequence = seq;
                }
            }
        }
        while let Ok(work) = self.work_rx.try_recv() {
            if work.epoch != self.epoch {
                continue;
            }
            match work.task {
                Task::ClipboardUnpacked(id, result) => {
                    self.busy_in = false;
                    if self
                        .cancel_flags
                        .remove(&id)
                        .is_some_and(|c| c.load(SeqCst))
                    {
                        continue;
                    }
                    if let Some((_, sequence)) = self.file_clip_in.as_ref().filter(|v| v.0 == id) {
                        match result {
                            Ok(paths) => {
                                self.pending_file_clipboard =
                                    Some((id, paths, *sequence, Instant::now()))
                            }
                            Err(_) => {
                                self.file_clip_in = None;
                                s.progress(&id, 0, "复制文件校验/展开失败，未写入剪贴板");
                                self.link.send(Message::Cancel {
                                    id,
                                    reason: "复制文件展开失败".into(),
                                })?;
                            }
                        }
                    }
                }
                Task::DragAnnounced(id, result) => {
                    if !self.drag_out.as_ref().is_some_and(|v| v.0 == id) {
                        continue;
                    }
                    match result {
                        Ok(entries) => {
                            let name = entries
                                .iter()
                                .filter(|e| e.parts.len() == 1)
                                .map(|e| e.parts[0].as_str())
                                .collect::<Vec<_>>()
                                .join("、");
                            let size = entries.iter().map(|e| e.size).sum();
                            s.transfer(
                                &Offer {
                                    id: id.clone(),
                                    name,
                                    size,
                                    hash: String::new(),
                                },
                                false,
                            );
                            self.link.send(Message::DragManifest {
                                id,
                                entries,
                                return_lease: self.drag_return_lease,
                            })?;
                        }
                        Err(_) => {
                            self.cancel_drag(s)?;
                            s.view.lock().unwrap().drag_status =
                                "无法读取文件夹结构或超过实验版限制；原文件保留".into();
                        }
                    }
                }
                Task::DragPacked(id, result) => {
                    crate::diagnostics::trace("payload-packed", [result.is_ok() as u64, 0, 0]);
                    self.busy_out = false;
                    if self
                        .cancel_flags
                        .remove(&id)
                        .is_some_and(|c| c.load(SeqCst))
                        || !self.drag_out.as_ref().is_some_and(|v| v.0 == id)
                    {
                        continue;
                    }
                    match result {
                        Ok(file) => {
                            if let Some(row) = s
                                .view
                                .lock()
                                .unwrap()
                                .transfers
                                .iter_mut()
                                .find(|r| r.id == id)
                            {
                                row.size = file.offer.size;
                            }
                            s.progress(&id, 0, "后台传输文件内容，目录出现不代表传输完成");
                            self.link.send(Message::DragOffer(file.offer.clone()))?;
                            self.outgoing = Some(file);
                            self.file_activity = Instant::now();
                        }
                        Err(_) => {
                            self.cancel_drag(s)?;
                            s.view.lock().unwrap().drag_status =
                                "无法准备拖放：链接/云文件、超限、文件变化或无法读取".into();
                        }
                    }
                }
                Task::DragUnpacked(id, result) => {
                    crate::diagnostics::trace("payload-unpacked", [result.is_ok() as u64, 0, 0]);
                    self.busy_in = false;
                    if self
                        .cancel_flags
                        .remove(&id)
                        .is_some_and(|c| c.load(SeqCst))
                        || !self.drag_in.as_ref().is_some_and(|v| v.0 == id)
                    {
                        continue;
                    }
                    match result {
                        Ok(paths) => {
                            if let Some(files) = &self.drag_virtual {
                                let root = paths
                                    .first()
                                    .and_then(|p| p.parent())
                                    .ok_or("missing staging root")?
                                    .to_path_buf();
                                if files.ready(root).is_err() {
                                    self.cancel_drag(s)?;
                                    continue;
                                }
                                crate::diagnostics::trace("payload-verified", [0; 3]);
                            }
                            self.drag_in = Some((id.clone(), Some(paths)));
                            let mut view = s.view.lock().unwrap();
                            view.drag_status = "内容已校验，等待 Windows 完成目标复制".into();
                            if let Some(t) = view.transfers.iter_mut().find(|t| t.id == id) {
                                t.progress = t.size;
                                t.state = "内容已校验，目标复制中（尚未完成）".into();
                            }
                        }
                        Err(_) => {
                            self.cancel_drag(s)?;
                            s.view.lock().unwrap().drag_status =
                                "文件展开/校验失败，未交给目标应用".into();
                        }
                    }
                }
                Task::Send(id, result) => {
                    self.busy_out = false;
                    if self
                        .cancel_flags
                        .remove(&id)
                        .is_some_and(|c| c.load(SeqCst))
                    {
                        drop(result);
                        continue;
                    }
                    match result {
                        Ok(file) => {
                            s.progress(&id, 0, "等待接收端确认");
                            if self.file_clip_out.as_ref() == Some(&id) {
                                if let Some(row) = s
                                    .view
                                    .lock()
                                    .unwrap()
                                    .transfers
                                    .iter_mut()
                                    .find(|t| t.id == id)
                                {
                                    row.size = file.offer.size;
                                }
                                self.link
                                    .send(Message::FileClipboardOffer(file.offer.clone()))?;
                            } else {
                                self.link.send(Message::Offer(file.offer.clone()))?;
                            }
                            self.outgoing = Some(file);
                            self.file_activity = Instant::now();
                        }
                        Err(_) => {
                            if self.file_clip_out.as_ref() == Some(&id) {
                                self.file_clip_out = None;
                            }
                            s.progress(&id, 0, "文件无法读取或文件名不受支持");
                            s.error("文件无法读取或文件名不受支持");
                        }
                    }
                }
                Task::Receive(id, result) => {
                    self.busy_in = false;
                    if self
                        .cancel_flags
                        .remove(&id)
                        .is_some_and(|c| c.load(SeqCst))
                    {
                        drop(result);
                        continue;
                    }
                    match result {
                        Ok((file, prefix)) => {
                            self.link.send(Message::Accept {
                                id,
                                offset: file.offset,
                                prefix,
                            })?;
                            self.incoming = Some(file);
                        }
                        Err(_) => {
                            s.progress(&id, 0, "接收目录/未完成文件不可用");
                            if self.file_clip_in.as_ref().is_some_and(|v| v.0 == id) {
                                self.file_clip_in = None;
                            } else if self.drag_in.as_ref().is_some_and(|v| v.0 == id) {
                                self.cancel_drag(s)?;
                                self.local(s, d)?;
                            }
                            self.link.send(Message::Cancel {
                                id,
                                reason: "接收目录或未完成文件不可用".into(),
                            })?;
                        }
                    }
                }
                Task::Prefix(id, result) => {
                    self.busy_out = false;
                    if self
                        .cancel_flags
                        .remove(&id)
                        .is_some_and(|c| c.load(SeqCst))
                    {
                        drop(result);
                        continue;
                    }
                    match result {
                        Ok((mut file, matches)) => {
                            if matches {
                                s.progress(&id, file.offset, "发送中");
                            } else {
                                if file.retries > 0 {
                                    return Err("repeated resume mismatch".into());
                                }
                                file.retries += 1;
                                file.waiting = true;
                                self.link.send(Message::Restart { id })?;
                            }
                            self.outgoing = Some(file);
                        }
                        Err(_) => {
                            if self.drag_out.as_ref().is_some_and(|v| v.0 == id) {
                                self.cancel_drag(s)?;
                                self.local(s, d)?;
                            }
                            if self.file_clip_out.as_ref() == Some(&id) {
                                self.file_clip_out = None;
                            }
                            self.link.send(Message::Cancel {
                                id,
                                reason: "源文件无法续传".into(),
                            })?;
                            s.error("源文件无法续传");
                        }
                    }
                }
                Task::Committed(id, result) => {
                    self.busy_in = false;
                    if self
                        .cancel_flags
                        .remove(&id)
                        .is_some_and(|c| c.load(SeqCst))
                    {
                        drop(result);
                        continue;
                    }
                    match result {
                        Ok(path) => {
                            let size = s
                                .view
                                .lock()
                                .unwrap()
                                .transfers
                                .iter()
                                .find(|f| f.id == id)
                                .map(|f| f.size)
                                .unwrap_or(0);
                            if self.file_clip_in.as_ref().is_some_and(|v| v.0 == id) {
                                self.busy_in = true;
                                s.progress(&id, size, "已校验，正在准备右键粘贴");
                                let flag = Arc::new(AtomicBool::new(false));
                                self.cancel_flags.insert(id.clone(), flag.clone());
                                let tx = self.work_tx.clone();
                                let epoch = self.epoch;
                                thread::spawn(move || {
                                    let result = crate::bundle::unpack(
                                        &path,
                                        &path.parent().unwrap().join("payload"),
                                        &flag,
                                    );
                                    let _ = tx.send(Work {
                                        epoch,
                                        task: Task::ClipboardUnpacked(id, result),
                                    });
                                });
                            } else if self.drag_in.as_ref().is_some_and(|v| v.0 == id) {
                                s.progress(&id, size, "已校验，正在准备原生拖放");
                                self.link.send(Message::Complete { id: id.clone() })?;
                                self.busy_in = true;
                                let flag = Arc::new(AtomicBool::new(false));
                                self.cancel_flags.insert(id.clone(), flag.clone());
                                let tx = self.work_tx.clone();
                                let epoch = self.epoch;
                                thread::spawn(move || {
                                    let dest = path.parent().unwrap().join("payload");
                                    let result = crate::bundle::unpack(&path, &dest, &flag);
                                    let _ = tx.send(Work {
                                        epoch,
                                        task: Task::DragUnpacked(id, result),
                                    });
                                });
                            } else {
                                s.progress(&id, size, "完成 · SHA-256 已校验");
                                self.link.send(Message::Complete { id })?;
                            }
                        }
                        Err(_) => {
                            s.progress(&id, 0, "校验/保存失败 · 未标记完成");
                            if self.file_clip_in.as_ref().is_some_and(|v| v.0 == id) {
                                self.file_clip_in = None;
                            }
                            if self.drag_in.as_ref().is_some_and(|v| v.0 == id) {
                                self.cancel_drag(s)?;
                                self.local(s, d)?;
                            }
                            self.link.send(Message::Cancel {
                                id,
                                reason: "SHA-256 校验或保存失败".into(),
                            })?;
                        }
                    }
                }
            }
        }
        if self.outgoing.is_none() && !self.busy_out {
            if let Some(path) = self.jobs.pop_front() {
                self.busy_out = true;
                let id = protocol::random_id()?;
                let flag = Arc::new(AtomicBool::new(false));
                self.cancel_flags.insert(id.clone(), flag.clone());
                let placeholder = Offer {
                    id: id.clone(),
                    name: path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    size: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                    hash: String::new(),
                };
                s.transfer(&placeholder, false);
                s.progress(&id, 0, "计算 SHA-256（后台，可取消）");
                let tx = self.work_tx.clone();
                let epoch = self.epoch;
                thread::spawn(move || {
                    let result = files::prepare_send_cancellable(&path, id.clone(), Some(&flag));
                    let _ = tx.send(Work {
                        epoch,
                        task: Task::Send(id, result),
                    });
                });
            }
        }
        if self.link.idle() {
            if let Some(file) = self.outgoing.as_mut() {
                if !file.waiting {
                    if file.offset == file.offer.size {
                        file.waiting = true;
                        file.finishing = true;
                        s.progress(&file.offer.id, file.offset, "等待对方校验");
                        self.link.send(Message::Finish {
                            id: file.offer.id.clone(),
                        })?;
                    } else {
                        let mut bytes =
                            vec![0; protocol::CHUNK.min((file.offer.size - file.offset) as usize)];
                        file.file.read_exact(&mut bytes)?;
                        let offset = file.offset;
                        file.offset += bytes.len() as u64;
                        file.waiting = true;
                        self.link.send(Message::Chunk {
                            id: file.offer.id.clone(),
                            offset,
                            data: STANDARD.encode(bytes),
                        })?;
                    }
                }
            }
        }
        if self.file_activity.elapsed() > Duration::from_secs(180)
            && (self.outgoing.is_some() || self.pending_offer.is_some() || self.incoming.is_some())
        {
            return Err("file transfer timed out".into());
        }
        Ok(())
    }
    fn forward_input(&mut self, event: Input, s: &Shared) -> Result<()> {
        if let Some((lease, _, _)) = self.outgoing_lease {
            if s.mode.load(SeqCst) == SENDING {
                if !event.valid(self.screen) {
                    return Err("local input invalid".into());
                }
                self.link.send(Message::Input { lease, event })?;
            }
        }
        Ok(())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(files) = &self.drag_virtual {
            files.cancel();
        }
        for flag in self.cancel_flags.values() {
            flag.store(true, SeqCst);
        }
    }
}
fn connection_error(error: &(dyn std::error::Error + Send + Sync + 'static)) -> String {
    use std::io::ErrorKind;
    let reason = if let Some(io) = error.downcast_ref::<std::io::Error>() {
        match io.kind() {
            ErrorKind::ConnectionRefused => {
                "对方拒绝连接。请确认另一台程序仍打开，设置中的地址与其实际 IPv4 一致，端口正在监听"
            }
            ErrorKind::TimedOut => "连接超时。请核对双方地址、局域网连通性及系统对本程序的网络许可",
            ErrorKind::PermissionDenied => "系统拒绝本程序访问网络。请检查本程序的网络许可",
            ErrorKind::AddrNotAvailable => "地址不可用。请在设置中选择当前有效的本机局域网地址",
            _ => "网络连接未建立。请核对两端地址和程序运行状态",
        }
    } else {
        "无法准备安全连接。请重新核对已信任设备的身份及程序版本"
    };
    format!("连接失败：{reason}。可点击重新连接；无需删除配对")
}
fn listen_error(error: &std::io::Error) -> String {
    use std::io::ErrorKind;
    let reason = match error.kind() {
        ErrorKind::AddrInUse => "端口已被占用，请检查是否同时打开了多个LiveDrop",
        ErrorKind::AddrNotAvailable => "本机地址已失效，请在设置选择当前局域网IPv4",
        ErrorKind::PermissionDenied => "系统拒绝监听，请检查本程序网络许可或端口保留",
        _ => "本机监听未建立，请检查设置中的连接地址",
    };
    format!(
        "监听失败：{reason}（系统代码 {}）",
        error.raw_os_error().unwrap_or(0)
    )
}
fn worker(
    identity: Identity,
    mut settings: Settings,
    mut peer: Option<Peer>,
    desktop: Arc<dyn Desktop>,
    s: Arc<Shared>,
    commands: Receiver<Command>,
    hooks: Receiver<Hook>,
) {
    let _guard = Guard {
        shared: s.clone(),
        desktop: desktop.clone(),
    };
    let mut listener: Option<TcpListener> = None;
    let mut listen_retry: Option<Instant> = None;
    let mut session: Option<Session> = None;
    let mut outbound = false;
    let mut epoch = 0;
    let mut paused = false;
    let mut release_retry = Instant::now();
    loop {
        if listener.is_none()
            && listen_retry.is_none_or(|last| last.elapsed() >= Duration::from_secs(2))
        {
            listen_retry = Some(Instant::now());
            match TcpListener::bind(settings.listen) {
                Ok(l) => {
                    let _ = l.set_nonblocking(true);
                    listener = Some(l);
                    s.view.lock().unwrap().listener = Some(settings.listen);
                    s.view.lock().unwrap().listener_error = None;
                    if session.is_none() && !s.connecting.load(SeqCst) {
                        s.status("等待连接 · 双方导入配对码并信任后，任选一端点击连接");
                        let mut view = s.view.lock().unwrap();
                        if view.error.starts_with("监听失败：") {
                            view.error.clear();
                        }
                    }
                }
                Err(error) => {
                    let message = listen_error(&error);
                    {
                        let mut view = s.view.lock().unwrap();
                        view.listener = None;
                        view.listener_error = Some(message.clone());
                    }
                    if session.is_none() && !s.connecting.load(SeqCst) {
                        s.status("本机监听失败 · 请检查设置中的连接地址");
                        let mut view = s.view.lock().unwrap();
                        if view.error.is_empty() || view.error.starts_with("监听失败：") {
                            view.error = message;
                        }
                    }
                }
            }
        }
        for _ in 0..128 {
            let Ok(command) = commands.try_recv() else {
                break;
            };
            match command {
                Command::DragFiles {
                    id,
                    paths,
                    right,
                    fraction,
                } => {
                    if let Some(active) = session.as_mut().filter(|a| {
                        a.hello
                            && a.outgoing.is_none()
                            && !a.busy_out
                            && a.jobs.is_empty()
                            && a.drag_out.is_none()
                            && a.drag_in.is_none()
                    }) {
                        if settings.allow_drag
                            && s.drag_phase.load(SeqCst) == protocol::DRAG_PREPARING
                            && !s.drag_cancel.load(SeqCst)
                            && s.peer_drag.load(SeqCst)
                            && s.allow_input.load(SeqCst)
                            && !s.locked.load(SeqCst)
                            && protocol::hex(&id, 32)
                        {
                            active.drag_out = Some((id.clone(), right, fraction));
                            s.drag_cancel_reason.store(0, SeqCst);
                            *s.drag_transaction.lock().unwrap() = Some(id.clone());
                            active.drag_return_lease = if s.mode.load(SeqCst) == RECEIVING {
                                active.incoming_lease
                            } else {
                                None
                            };
                            active.busy_out = true;
                            let flag = Arc::new(AtomicBool::new(false));
                            active.cancel_flags.insert(id.clone(), flag.clone());
                            let tx = active.work_tx.clone();
                            let epoch = active.epoch;
                            let staging = settings.receive_dir.join(".livedrop-drag/outbound");
                            s.view.lock().unwrap().drag_status =
                                "正在准备文件/文件夹；保持按住鼠标，Esc 可取消".into();
                            s.error("");
                            thread::spawn(move || {
                                let result = (|| {
                                    let described = crate::bundle::describe(&paths, &flag);
                                    if let Ok(entries) = described {
                                        tx.send(Work {
                                            epoch,
                                            task: Task::DragAnnounced(id.clone(), Ok(entries)),
                                        })
                                        .map_err(|_| "session closed")?;
                                    } else {
                                        let _ = tx.send(Work {
                                            epoch,
                                            task: Task::DragAnnounced(id.clone(), described),
                                        });
                                        return Err("cannot describe drag payload".into());
                                    }
                                    let path = crate::bundle::pack(&paths, &staging, &id, &flag)?;
                                    files::prepare_send_cancellable(&path, id.clone(), Some(&flag))
                                })();
                                let _ = tx.send(Work {
                                    epoch,
                                    task: Task::DragPacked(id, result),
                                });
                            });
                            continue;
                        }
                    }
                    s.set_drag_phase(protocol::DRAG_IDLE);
                    s.view.lock().unwrap().drag_status =
                        "拖放未开始：需双方授权、启用共享且没有其他发送任务".into();
                }
                Command::DragPresented(id) => {
                    crate::diagnostics::trace("target-presented", [0; 3]);
                    if let Some(active) = session.as_mut() {
                        if let Some((_, lease)) = active.drag_grant.as_ref().filter(|v| v.0 == id) {
                            s.view.lock().unwrap().drag_status =
                                "目标原生拖放已就绪；等待拖到落点后松开左键".into();
                            if active.link.send(Message::Grant { lease: *lease }).is_err() {
                                s.cut.store(true, SeqCst);
                            }
                        }
                    }
                }
                Command::DragDropped(id) => {
                    crate::diagnostics::trace("target-dropped", [0; 3]);
                    if let Some(active) = session.as_mut() {
                        if active.drag_in.as_ref().is_some_and(|v| v.0 == id) {
                            active.drag_dropped = true;
                            active.drag_dropped_at = Some(Instant::now());
                            s.set_drag_phase(protocol::DRAG_IDLE);
                            let _ = active.link.send(Message::DragDropped { id });
                            s.view.lock().unwrap().drag_status =
                                "文件夹已交给目标，文件后台填充中；请查看进度，未完成前不要使用"
                                    .into();
                        }
                    }
                }
                Command::DragFinished(id, accepted) => {
                    crate::diagnostics::trace("target-finished", [accepted as u64, 0, 0]);
                    if let Some(active) = session.as_mut() {
                        if active.drag_in.as_ref().is_some_and(|v| v.0 == id) {
                            let accepted = accepted
                                && active.drag_virtual.as_ref().is_some_and(|f| {
                                    f.is_ready() || f.entries.iter().all(|e| e.directory)
                                });
                            if !accepted {
                                if let Some(files) = &active.drag_virtual {
                                    files.cancel();
                                }
                                let _ = active.cancel(&id, &s, false);
                            }
                            let _ = active.link.send(Message::DragResult {
                                id: id.clone(),
                                accepted,
                            });
                            active.drag_in = None;
                            s.clear_drag_transaction(&id);
                            active.drag_virtual = None;
                            active.drag_dropped = false;
                            active.drag_dropped_at = None;
                            active.drag_grant = None;
                            active.drag_return_lease = None;
                            s.set_drag_phase(protocol::DRAG_IDLE);
                            s.view.lock().unwrap().drag_status = if accepted {
                                "完成：Windows 目标复制成功，源文件保留"
                            } else {
                                "拖放取消或目标拒收；源文件保留"
                            }
                            .into();
                            {
                                let mut view = s.view.lock().unwrap();
                                if let Some(t) = view.transfers.iter_mut().find(|t| t.id == id) {
                                    if accepted {
                                        t.progress = t.size;
                                    }
                                    t.state = if accepted {
                                        "完成 · 目标复制成功"
                                    } else {
                                        "失败/取消 · 源文件保留"
                                    }
                                    .into();
                                }
                            }
                            if !accepted && active.local(&s, desktop.as_ref()).is_err() {
                                s.cut.store(true, SeqCst);
                            }
                        }
                    }
                }
                Command::Quit => return,
                Command::Pair(p) => {
                    while hooks.try_recv().is_ok() {}
                    paused = false;
                    session.take();
                    s.local();
                    if p.fingerprint().ok().as_deref() == Some(&identity.fingerprint()) {
                        s.error("不能与本机身份配对");
                    } else {
                        peer = Some(p);
                        s.error("");
                        s.status("已信任 · 等待对方确认后连接");
                    }
                }
                Command::Forget => {
                    paused = true;
                    session.take();
                    peer = None;
                    s.local();
                    s.status("设备信任已撤销");
                }
                Command::Connect => {
                    if session.as_ref().is_some_and(|active| active.hello)
                        || s.connecting.load(SeqCst)
                    {
                        continue;
                    }
                    while hooks.try_recv().is_ok() {}
                    paused = false;
                    session.take();
                    s.local();
                    s.cut.store(false, SeqCst);
                    if let Some(p) = peer.as_ref() {
                        s.connecting.store(true, SeqCst);
                        s.error("");
                        s.status("正在连接并验证设备身份…");
                        match TcpStream::connect_timeout(&p.address, Duration::from_secs(2))
                            .map_err(|e| e.into())
                            .and_then(|socket| Link::client(socket, &identity, p))
                        {
                            Ok(link) => {
                                outbound = true;
                                epoch += 1;
                                session = Some(Session::new(
                                    link,
                                    epoch,
                                    s.clone(),
                                    desktop.clone(),
                                    &settings,
                                ));
                            }
                            Err(error) => {
                                {
                                    let mut view = s.view.lock().unwrap();
                                    view.status = "连接失败 · 可重新连接".into();
                                    view.error = connection_error(error.as_ref());
                                }
                                s.connecting.store(false, SeqCst);
                            }
                        }
                    } else {
                        s.status("尚未配对 · 请先确认设备身份");
                        s.error("先导入并确认对方配对码");
                    }
                }
                Command::Disconnect => {
                    paused = true;
                    session.take();
                    s.local();
                    s.status("已主动断开并暂停接入 · 点击连接/重连恢复");
                }
                Command::Settings(next) => {
                    if next.listen != settings.listen {
                        session.take();
                        listener.take();
                        listen_retry = None;
                        s.view.lock().unwrap().listener = None;
                    }
                    settings = next;
                    s.allow_input.store(settings.allow_input, SeqCst);
                    s.allow_drag.store(settings.allow_drag, SeqCst);
                    s.peer_right.store(settings.peer_right, Relaxed);
                    s.edge_delay.store(settings.edge_delay_ms, Relaxed);
                }
                Command::Files(paths) => {
                    if let Some(session) = session.as_mut().filter(|f| f.hello) {
                        if session.jobs.len() + paths.len() <= 100 {
                            session.jobs.extend(paths);
                        } else {
                            s.error("最多排队 100 个文件");
                        }
                    } else {
                        s.error("文件发送需要先连接已信任设备");
                    }
                }
                Command::Accept(id, yes) => {
                    if let Some(session) = session.as_mut() {
                        if session.accept(&id, yes, &settings, &s).is_err() {
                            s.error("无法处理文件接收请求");
                        }
                    }
                }
                Command::Cancel(id) => {
                    if let Some(session) = session.as_mut() {
                        if session.file_clip_out.as_ref() == Some(&id)
                            || session.file_clip_in.as_ref().is_some_and(|v| v.0 == id)
                        {
                            if session.cancel_file_clipboard(&s).is_err() {
                                s.cut.store(true, SeqCst);
                            }
                            continue;
                        }
                        let drag = session.drag_in.as_ref().is_some_and(|v| v.0 == id)
                            || session.drag_out.as_ref().is_some_and(|v| v.0 == id);
                        let result = if drag {
                            session
                                .cancel_drag(&s)
                                .and_then(|_| session.local(&s, desktop.as_ref()))
                        } else {
                            session.cancel(&id, &s, true)
                        };
                        if result.is_err() {
                            s.cut.store(true, SeqCst);
                        }
                    }
                }
                Command::Clipboard => {
                    if let Some(session) = session.as_mut() {
                        if session.send_clipboard(desktop.as_ref(), &settings).is_err() {
                            s.error("剪贴板被占用、不是纯文本或超过 64 KiB");
                        }
                    } else {
                        s.error("发送剪贴板需要先连接");
                    }
                }
            }
        }
        if s.cut.swap(false, SeqCst) {
            session.take();
            s.local();
            s.status("已安全断开：输入队列拥塞或紧急停止");
        }
        if let Some(listener) = listener.as_ref() {
            if let Ok((socket, addr)) = listener.accept() {
                if !paused && crate::link::lan(addr.ip()) {
                    if let Some(p) = peer.as_ref() {
                        // During simultaneous dialing, keep exactly one TCP direction.
                        // Never replace an established session with an incoming connection.
                        let prefer_incoming = outbound
                            && session.as_ref().is_some_and(|active| !active.hello)
                            && addr.ip() == p.address.ip()
                            && p.fingerprint().is_ok_and(|fp| identity.fingerprint() > fp);
                        if session.is_none() || prefer_incoming {
                            if let Ok(link) = Link::server(socket, &identity, p) {
                                session.take();
                                outbound = false;
                                epoch += 1;
                                session = Some(Session::new(
                                    link,
                                    epoch,
                                    s.clone(),
                                    desktop.clone(),
                                    &settings,
                                ));
                            }
                        }
                    }
                }
            }
        }
        if let Some(active) = session.as_mut() {
            if let Err(error) = active
                .tick(&s, desktop.as_ref(), &settings, &hooks)
                .and_then(|_| active.link.flush_pending())
            {
                let operation = active.operation;
                session.take();
                s.local();
                s.error(&format!(
                    "连接已关闭（{}）：{}；本机控制已恢复",
                    operation,
                    crate::diagnostics::failure(error.as_ref())
                ));
                s.status("已断开 · 可点击重新连接");
                s.view.lock().unwrap().offers.clear();
            }
        }
        if session.is_none() {
            s.connecting.store(false, SeqCst);
            while hooks.try_recv().is_ok() {}
        }
        if s.mode.load(SeqCst) == LOCAL && release_retry.elapsed() > Duration::from_millis(200) {
            desktop.release_all();
            release_retry = Instant::now();
        }
        thread::sleep(Duration::from_millis(1));
    }
}
