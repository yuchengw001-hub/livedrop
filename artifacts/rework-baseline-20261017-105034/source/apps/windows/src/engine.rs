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
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into()),
            listen: "127.0.0.1:45871".parse().unwrap(),
            receive_dir: std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Downloads/LiveDrop"),
            peer_right: true,
            allow_input: false,
            clipboard: 4,
            auto_accept: false,
            edge_delay_ms: 250,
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
}
pub struct Shared {
    pub connected: AtomicBool,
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
            connected: AtomicBool::new(false),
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
            }),
        }
    }
    pub fn local(&self) {
        self.mode.store(LOCAL, SeqCst);
        self.cooldown.store(ticks() + 1000, Relaxed);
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
        self.shared.local();
        self.desktop.release_all();
        let mut view = self.shared.view.lock().unwrap();
        view.offers.clear();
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
        Self {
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
        s.mode.store(LOCAL, SeqCst);
        s.cooldown.store(ticks() + 1000, Relaxed);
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
        })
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
                    || version != 1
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
                s.error("");
                s.view.lock().unwrap().peer = name;
                s.status("已连接 · TLS 1.3 双向认证");
            }
            Message::Ping {} => {}
            Message::Take {
                lease,
                right,
                fraction,
            } => {
                if lease == 0
                    || !s.allow_input.load(Relaxed)
                    || s.locked.load(Relaxed)
                    || s.mode.load(SeqCst) != LOCAL
                    || self.incoming_lease.is_some()
                    || self.outgoing_lease.is_some()
                    || !d.can_switch()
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
                    self.link.send(Message::Grant { lease })?;
                }
            }
            Message::Grant { lease } => {
                if let Some((active, right, fraction)) = self.outgoing_lease {
                    if active == lease
                        && s.mode.load(SeqCst) == PENDING
                        && s.allow_input.load(Relaxed)
                        && !s.locked.load(Relaxed)
                        && d.can_switch()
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
                if let Some(f) = self.outgoing.as_mut().filter(|f| f.offer.id == id) {
                    if offset != f.offset || !f.waiting || f.finishing {
                        return Err("unexpected file acknowledgement".into());
                    }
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
                if let Some(f) = self.outgoing.as_ref().filter(|f| f.offer.id == id) {
                    if f.offset != f.offer.size || !f.waiting || !f.finishing {
                        return Err("premature file completion".into());
                    }
                    s.progress(&id, f.offer.size, "完成 · SHA-256 已校验");
                    self.outgoing.take();
                }
            }
            Message::Cancel { id, reason } => {
                if reason.len() > 256 {
                    return Err("invalid cancellation".into());
                }
                self.cancel(&id, s, false)?;
                s.progress(&id, 0, "对方取消或校验失败");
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
        let messages = self.link.poll()?;
        if self.link.authenticated && !self.sent_hello {
            self.link.send(Message::Hello {
                version: 1,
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
            return Err("message rate limit".into());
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
            || s.mode.load(SeqCst) == LOCAL)
            && (self.outgoing_lease.is_some() || self.incoming_lease.is_some())
        {
            self.local(s, d)?;
        }
        for _ in 0..256 {
            let Ok(event) = hooks.try_recv() else {
                break;
            };
            match event {
                Hook::Begin { right, fraction } => self.begin(right, fraction, s)?,
                Hook::Event(event) => {
                    if let Some((lease, _, _)) = self.outgoing_lease {
                        if s.mode.load(SeqCst) == SENDING {
                            if !event.valid(self.screen) {
                                return Err("local input invalid".into());
                            }
                            self.link.send(Message::Input { lease, event })?;
                        }
                    }
                }
            }
        }
        if self.ping.elapsed() >= Duration::from_millis(500) {
            self.link.send(Message::Ping {})?;
            self.ping = Instant::now();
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
                            self.link.send(Message::Offer(file.offer.clone()))?;
                            self.outgoing = Some(file);
                            self.file_activity = Instant::now();
                        }
                        Err(_) => {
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
                        Ok(_) => {
                            let size = s
                                .view
                                .lock()
                                .unwrap()
                                .transfers
                                .iter()
                                .find(|f| f.id == id)
                                .map(|f| f.size)
                                .unwrap_or(0);
                            s.progress(&id, size, "完成 · SHA-256 已校验");
                            self.link.send(Message::Complete { id })?;
                        }
                        Err(_) => {
                            s.progress(&id, 0, "校验/保存失败 · 未标记完成");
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
}
impl Drop for Session {
    fn drop(&mut self) {
        for flag in self.cancel_flags.values() {
            flag.store(true, SeqCst);
        }
    }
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
    let mut session: Option<Session> = None;
    let mut epoch = 0;
    let mut paused = false;
    let mut release_retry = Instant::now();
    loop {
        if listener.is_none() {
            match TcpListener::bind(settings.listen) {
                Ok(l) => {
                    let _ = l.set_nonblocking(true);
                    listener = Some(l);
                    s.status("等待连接 · 双方导入配对码并信任后，任选一端点击连接");
                }
                Err(_) => {
                    s.error("监听失败：检查本机 IP、端口占用和防火墙");
                }
            }
        }
        for _ in 0..128 {
            let Ok(command) = commands.try_recv() else {
                break;
            };
            match command {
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
                    while hooks.try_recv().is_ok() {}
                    paused = false;
                    session.take();
                    s.local();
                    s.cut.store(false, SeqCst);
                    if let Some(p) = peer.as_ref() {
                        s.status("正在连接并验证设备身份…");
                        match TcpStream::connect_timeout(&p.address, Duration::from_secs(2))
                            .map_err(|e| e.into())
                            .and_then(|socket| Link::client(socket, &identity, p))
                        {
                            Ok(link) => {
                                epoch += 1;
                                session = Some(Session::new(
                                    link,
                                    epoch,
                                    s.clone(),
                                    desktop.clone(),
                                    &settings,
                                ));
                            }
                            Err(_) => s.error("连接失败：检查双方已信任、地址端口和防火墙"),
                        }
                    } else {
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
                    }
                    settings = next;
                    s.allow_input.store(settings.allow_input, SeqCst);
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
                        if session.cancel(&id, &s, true).is_err() {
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
                if !paused && session.is_none() && crate::link::lan(addr.ip()) {
                    if let Some(p) = peer.as_ref() {
                        if let Ok(link) = Link::server(socket, &identity, p) {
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
        if let Some(active) = session.as_mut() {
            if let Err(_error) = active.tick(&s, desktop.as_ref(), &settings, &hooks) {
                session.take();
                s.local();
                s.error("连接已关闭：身份/协议、输入权限、网络超时或文件异常；本机控制已恢复");
                s.status("已断开 · 可点击重新连接");
                s.view.lock().unwrap().offers.clear();
            }
        }
        if session.is_none() {
            while hooks.try_recv().is_ok() {}
        }
        if s.mode.load(SeqCst) == LOCAL && release_retry.elapsed() > Duration::from_millis(200) {
            desktop.release_all();
            release_retry = Instant::now();
        }
        thread::sleep(Duration::from_millis(2));
    }
}
